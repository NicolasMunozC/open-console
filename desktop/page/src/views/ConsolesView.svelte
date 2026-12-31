<script>
  import { onMount, tick } from 'svelte';
  import ConsoleCard from '../components/ConsoleCard.svelte';
  import CreateConsoleForm from '../components/CreateConsoleForm.svelte';
  import {
    canConfirmStop,
    confirmMessage,
    confirmTitle,
    consoleBadge,
    discoveryFor,
    discoveryGlobalWarning,
    hasOpenSession,
    isTransitional,
    profileDisplay,
    gameOf,
    imageOutdatedOf,
    restartConfirmMessage,
    restartConfirmTitle,
    restartRequiredOf,
    resourceErrors,
    sessionOf,
  } from '../lib/consoleText.js';
  import { normalizeError } from '../lib/errors.js';
  import { shouldRestoreFocus } from '../lib/focus.js';
  import {
    PAIRING_POLL_MS,
    isSunshineUnavailable,
    nextDevicesRetryDelay,
    normalizeDevices,
    normalizePairingRequests,
    pairingErrorMessage,
    unpairErrorMessage,
  } from '../lib/pairing.js';
  import { createConsoleError, createUnreadableConsoleError, parseCreatedConsole, parsePairingOutcome } from '../lib/consoleAdmin.js';

  let {
    viewState,
    bridge,
    store = null,
    openConfirm = () => {},
    announce = () => {},
    setFirewallFact = () => {},
    clearFirewallFacts = () => {},
    nextFirewallFactSeq = () => 0,
    dialogOpen = false,
    active = true,
  } = $props();

  /**
   * @typedef {{ code: string, message: string, status?: number, outcome?: any }} ErrorShape
   * @typedef {{ epoch: number, token: number, busy: 'start' | 'stop' | 'restart' | null, lastAction: 'start' | 'stop' | 'restart' | 'restart_start' | null, error: ErrorShape | null, warnings: string[], syncing: boolean, confirmedRunning: boolean | null, confirmedRevision?: number | null }} Feedback
   * @typedef {{ epoch: number, connectionSession: number, runningPeriod: number, attemptSeq: number, status: 'loading' | 'waiting' | 'known' | 'unknown', devices: any[], error: ErrorShape | null, waitingSince?: number | null }} DevicesEntry
   * @typedef {{ epoch: number, token: number, status: 'pending' | 'opening' | 'open' | 'needs', error: ErrorShape | null, setupComplete?: boolean }} FirewallEntry
   * @typedef {{ epoch: number, notice: { kind: 'ok' | 'err' | 'info', title: string, body: string, code?: string | null, pairingSuccess?: boolean } }} NoticeEntry
   * @typedef {{ epoch: number, token: number, busyUuid: string | null, error: ErrorShape | null, errorTarget?: string | null }} UnpairEntry
   * @typedef {{ index: number, epoch: number, token: number, requests: any[], unreadableRequests: number, selectedId: string | null, submitting: boolean, error: ErrorShape | null, startedRunning: boolean, pollTimeouts: number, pollError: boolean }} PairingEntry
   * @typedef {{ index: number, name: string, port: number, token: number }} CreatedPending
   * @typedef {{ token: number, before: Set<number>, connectionKey: string }} UnknownCreate
   */

  let feedback = $state(/** @type {Record<string, Feedback>} */ ({}));
  let devices = $state(/** @type {Record<string, DevicesEntry>} */ ({}));
  let firewalls = $state(/** @type {Record<string, FirewallEntry>} */ ({}));
  let notices = $state(/** @type {Record<string, NoticeEntry>} */ ({}));
  let unpairs = $state(/** @type {Record<string, UnpairEntry>} */ ({}));
  let pairing = $state(/** @type {PairingEntry | null} */ (null));
  let createOpen = $state(false);
  let createdPending = $state(/** @type {CreatedPending | null} */ (null));
  let createOutcomePending = $state(false);
  let unknownCreate = $state.raw(/** @type {UnknownCreate | null} */ (null));
  let pageVisible = $state(true);
  let instanceTick = $state(0);
  let consolesRevision = $state(0);
  let linkSession = $state(0);
  let alive = false;
  let linkKey = null;

  /** @type {Map<number, number>} */
  const epochs = new Map();
  /** @type {Map<number, string>} */
  const identities = new Map();
  /** @type {Map<number, number>} */
  const deviceTokens = new Map();
  /** @type {Map<number, { epoch: number, connectionSession: number, runningPeriod: number, attemptSeq: number, token: number, timer: ReturnType<typeof setTimeout> }>} */
  const deviceRetryTimers = new Map();
  /** @type {Map<number, { epoch: number, period: number }>} */
  const runningPeriods = new Map();
  /** @type {Map<string, number>} */
  const attemptSeqs = new Map();
  /** @type {Map<string, number>} */
  const activeAttempts = new Map();
  let periodSeq = 0;
  let attemptSeqCounter = 0;
  let actionSeq = 0;
  let deviceSeq = 0;
  let firewallSeq = 0;
  let pairingSeq = 0;
  let unpairSeq = 0;
  let createSeq = 0;
  let createInFlight = false;
  let unknownChecking = false;
  const POWER_SYNC_TIMEOUT_MS = 3000;
  /** @type {ReturnType<typeof setTimeout> | null} */
  let pollTimer = null;
  let pollInFlight = 0;

  const discoveryGlobal = $derived(discoveryGlobalWarning(viewState));
  const errors = $derived(resourceErrors(viewState));
  const canRefreshUnknownCreate = $derived(
    viewState.connection === 'ready' || viewState.connection === 'rebuilding',
  );

  const pollKey = $derived.by(() => {
    const entry = pairing;
    if (!entry) return '';
    if (!active || !pageVisible) return '';
    if (viewState.connection !== 'ready' || viewState.ready !== true) return '';
    const item = (viewState.consoles || []).find((console) => console.index === entry.index);
    if (!item || !item.running) return '';
    if ((epochs.get(entry.index) ?? 0) !== entry.epoch) return '';
    return `${entry.token}:${entry.epoch}`;
  });

  const consoleRows = $derived.by(() => {
    void instanceTick;
    return (viewState.consoles || []).map((rawItem) => {
      const epoch = epochOf(rawItem.index);
      const entry = feedbackFor(rawItem.index);
      const item =
        entry.confirmedRunning !== null
          ? { ...rawItem, running: entry.confirmedRunning }
          : rawItem;
      const pairingOpen =
        Boolean(pairing) && pairing.index === rawItem.index && pairing.epoch === epoch;
      const hostName = hostNameFor(rawItem);
      return {
        item,
        epoch,
        entry,
        session: sessionOf(item),
        profile: profileDisplay(item, viewState.profiles),
        game: gameOf(item),
        badge: consoleBadge(item, entry),
        transition: isTransitional(item),
        red: discoveryFor(viewState, rawItem.index),
        devices: visibleDeviceEntry(rawItem.index, epoch),
        firewall: entryFor(firewalls, rawItem.index, epoch),
        notice: entryFor(notices, rawItem.index, epoch)?.notice ?? null,
        pairingOpen,
        pairingState: pairingOpen ? pairing : null,
        hostName,
        starting: entry.busy === 'start',
        pairingLocked: Boolean(pairing && pairing.submitting),
        unpairEntry: unpairFor(rawItem.index),
        restartRequired: restartRequiredOf(item, viewState.profiles, viewState.games),
        imageOutdated: imageOutdatedOf(item),
      };
    });
  });

  onMount(() => {
    alive = true;
    pageVisible = typeof document === 'undefined' || document.visibilityState !== 'hidden';
    const onVisibility = () => {
      pageVisible = typeof document === 'undefined' || document.visibilityState !== 'hidden';
    };
    document.addEventListener('visibilitychange', onVisibility);
    let lastStoreConnection = null;
    let lastStoreConsoles = null;
    const offStore =
      store && typeof store.subscribe === 'function'
        ? store.subscribe((next) => {
            if (!alive || !next) return;
            if (lastStoreConnection !== null && next.connection !== lastStoreConnection) {
              advanceLinkSession();
            }
            lastStoreConnection = next.connection;
            const consoles = next.consoles || [];
            if (lastStoreConsoles === null) {
              lastStoreConsoles = consoles;
            } else if (consoles !== lastStoreConsoles) {
              lastStoreConsoles = consoles;
              consolesRevision += 1;
            }
            trackConsoleInstances(consoles);
            observeRunningConsoles(consoles);
          })
        : null;
    return () => {
      alive = false;
      document.removeEventListener('visibilitychange', onVisibility);
      clearPollTimer();
      clearAllDeviceRetries();
      if (typeof offStore === 'function') offStore();
    };
  });

  function advanceLinkSession() {
    linkSession += 1;
    clearAllDeviceRetries();
    devices = {};
  }

  /** @param {any[]} list */
  function trackConsoleInstances(list) {
    const seen = new Set();
    let changed = false;
    for (const item of list) {
      const index = item.index;
      seen.add(index);
      const identity = `${item.name ?? ''}\u0000${item.port ?? ''}`;
      if (!identities.has(index)) {
        if (!epochs.has(index)) epochs.set(index, 0);
        identities.set(index, identity);
      } else if (identities.get(index) !== identity) {
        identities.set(index, identity);
        epochs.set(index, (epochs.get(index) || 0) + 1);
        runningPeriods.delete(index);
        changed = true;
      }
    }
    for (const index of [...identities.keys()]) {
      if (!seen.has(index)) {
        identities.delete(index);
        epochs.set(index, (epochs.get(index) || 0) + 1);
        runningPeriods.delete(index);
        changed = true;
      }
    }
    if (changed) instanceTick += 1;
  }

  /** @param {any} rawItem @param {number} index @param {number} epoch */
  function runningOf(rawItem, index, epoch) {
    if (!rawItem) return false;
    const entry = feedback[index];
    if (entry && entry.epoch === epoch && entry.confirmedRunning !== null) {
      return entry.confirmedRunning === true;
    }
    return rawItem.running === true;
  }

  /** @param {any[]} list */
  function observeRunningConsoles(list) {
    const seen = new Set();
    for (const raw of list) {
      const index = raw.index;
      seen.add(index);
      const epoch = epochOf(index);
      const running = runningOf(raw, index, epoch);
      const rp = runningPeriods.get(index);
      if (!running) {
        if (rp) {
          runningPeriods.delete(index);
          invalidateDevices(index, epoch);
        }
      } else if (!rp || rp.epoch !== epoch) {
        ensureRunningPeriod(index, epoch);
        invalidateDevices(index, epoch);
      }
    }
    for (const [index, rp] of [...runningPeriods.entries()]) {
      if (!seen.has(index) || rp.epoch !== epochOf(index)) {
        runningPeriods.delete(index);
        invalidateDevices(index, epochOf(index));
      }
    }
  }

  /** @param {number} index */
  function epochOf(index) {
    return epochs.get(index) ?? 0;
  }

  /**
   * @param {Record<string, any>} map
   * @param {number} index
   * @param {number} epoch
   */
  function entryFor(map, index, epoch) {
    const entry = map[index];
    return entry && entry.epoch === epoch ? entry : null;
  }

  /** @param {any} item */
  function hostNameFor(item) {
    const discovery = discoveryFor(viewState, item.index);
    const announced =
      discovery && typeof discovery.announced_name === 'string' && discovery.announced_name
        ? discovery.announced_name
        : '';
    return announced || item.name;
  }

  /** @param {number} index @param {number} epoch */
  function sameInstance(index, epoch) {
    const item = (viewState.consoles || []).find((entry) => entry.index === index);
    return Boolean(item) && epochOf(index) === epoch;
  }

  /**
   * @param {Record<string, { epoch: number }>} map
   * @param {Set<number>} seen
   * @returns {{ next: any, changed: boolean }}
   */
  function pruneByEpoch(map, seen) {
    let changed = false;
    const next = { ...map };
    for (const [key, value] of Object.entries(next)) {
      const index = Number(key);
      if (!seen.has(index) || value.epoch !== epochOf(index)) {
        delete next[key];
        changed = true;
      }
    }
    return { next, changed };
  }

  $effect(() => {
    const list = viewState.consoles || [];
    trackConsoleInstances(list);
    const seen = new Set(list.map((item) => item.index));

    let feedbackChanged = false;
    const nextFeedback = { ...feedback };
    for (const [key, value] of Object.entries(nextFeedback)) {
      const index = Number(key);
      if (!seen.has(index) || value.epoch !== epochOf(index)) {
        delete nextFeedback[key];
        feedbackChanged = true;
      }
    }
    if (feedbackChanged) feedback = nextFeedback;

    const prunedDevices = pruneByEpoch(devices, seen);
    if (prunedDevices.changed) devices = prunedDevices.next;
    for (const [index, pending] of [...deviceRetryTimers.entries()]) {
      const entry = entryFor(devices, index, epochOf(index));
      if (
        !seen.has(index) ||
        pending.epoch !== epochOf(index) ||
        !entry ||
        entry.status !== 'waiting'
      ) {
        clearDeviceRetry(index);
      }
    }
    const prunedFirewalls = pruneByEpoch(firewalls, seen);
    if (prunedFirewalls.changed) firewalls = prunedFirewalls.next;
    const prunedNotices = pruneByEpoch(notices, seen);
    if (prunedNotices.changed) notices = prunedNotices.next;
    const prunedUnpairs = pruneByEpoch(unpairs, seen);
    if (prunedUnpairs.changed) unpairs = prunedUnpairs.next;
    for (const key of [...attemptSeqs.keys()]) {
      const [epochText, indexText] = key.split(':');
      const index = Number(indexText);
      if (!seen.has(index) || Number(epochText) !== epochOf(index)) {
        attemptSeqs.delete(key);
      }
    }
    for (const key of [...activeAttempts.keys()]) {
      const [epochText, indexText] = key.split(':');
      const index = Number(indexText);
      if (!seen.has(index) || Number(epochText) !== epochOf(index)) {
        activeAttempts.delete(key);
      }
    }
    for (const [index, rp] of [...runningPeriods.entries()]) {
      if (!seen.has(index) || rp.epoch !== epochOf(index)) runningPeriods.delete(index);
    }
  });

  $effect(() => {
    const revision = consolesRevision;
    for (const [indexText, entry] of Object.entries(feedback)) {
      if (entry.confirmedRunning === null || entry.confirmedRevision === revision) continue;
      updateFeedback(Number(indexText), entry.epoch, entry.token, { confirmedRunning: null });
    }
  });

  $effect(() => {
    const ready = viewState.connection === 'ready' && viewState.ready === true;
    const key = `${viewState.connection}:${viewState.ready ? '1' : '0'}`;
    if (linkKey !== null && linkKey !== key) advanceLinkSession();
    linkKey = key;
    void ready;
  });

  /** @param {number} index @returns {Feedback} */
  function feedbackFor(index) {
    const epoch = epochOf(index);
    const entry = feedback[index];
    if (!entry || entry.epoch !== epoch) {
      return {
        epoch,
        token: 0,
        busy: null,
        lastAction: null,
        error: null,
        warnings: [],
        syncing: false,
        confirmedRunning: null,
      };
    }
    return entry;
  }

  /**
   * @param {number} index
   * @param {number} epoch
   * @param {number | undefined} token
   * @param {Partial<Feedback>} patch
   */
  function updateFeedback(index, epoch, token, patch) {
    if (!alive) return false;
    if (!sameInstance(index, epoch)) return false;
    const base = feedbackFor(index);
    if (token !== undefined && base.token !== token) return false;
    feedback = { ...feedback, [index]: { ...base, ...patch, epoch } };
    return true;
  }

  /** @param {number} index */
  function unpairFor(index) {
    const epoch = epochOf(index);
    return (
      entryFor(unpairs, index, epoch) || {
        epoch,
        token: 0,
        busyUuid: null,
        error: null,
      }
    );
  }

  /**
   * @param {number} index
   * @param {number} epoch
   * @param {Partial<UnpairEntry>} patch
   */
  function setUnpair(index, epoch, patch) {
    if (!alive || !sameInstance(index, epoch)) return;
    const base = unpairFor(index);
    unpairs = { ...unpairs, [index]: { ...base, ...patch, epoch } };
  }

  /**
   * @param {number} index
   * @param {number} epoch
   * @param {{ kind: 'ok' | 'err' | 'info', title: string, body: string, code?: string | null }} notice
   */
  function setNotice(index, epoch, notice) {
    if (!alive || !sameInstance(index, epoch)) return;
    notices = { ...notices, [index]: { epoch, notice } };
  }

  /** @param {number} index */
  function clearNotice(index) {
    if (!notices[index]) return;
    const next = { ...notices };
    delete next[index];
    notices = next;
  }

  /** @param {number} index */
  function clearPairingSuccessNotice(index) {
    const entry = notices[index];
    if (!entry?.notice?.pairingSuccess) return;
    clearNotice(index);
  }

  /** @param {number} index */
  function dismissUnpairError(index) {
    const epoch = epochOf(index);
    const entry = entryFor(unpairs, index, epoch);
    if (!entry || !entry.error) return;
    setUnpair(index, epoch, { error: null, errorTarget: null });
  }

  /** @param {number} index @param {number} epoch @param {any[]} freshDevices */
  function clearMootUnpairError(index, epoch, freshDevices) {
    const entry = entryFor(unpairs, index, epoch);
    if (!entry || !entry.error || entry.busyUuid) return;
    const target = entry.errorTarget;
    const moot =
      target === '*'
        ? freshDevices.length === 0
        : typeof target === 'string' && target
          ? !freshDevices.some((device) => device.uuid === target)
          : false;
    if (moot) setUnpair(index, epoch, { error: null, errorTarget: null });
  }

  /** @param {number} index @param {number} epoch */
  function effectiveRunningFor(index, epoch) {
    const item = (viewState.consoles || []).find((entry) => entry.index === index);
    return runningOf(item, index, epoch);
  }

  /** @param {number} index @param {number} epoch */
  function ensureRunningPeriod(index, epoch) {
    const current = runningPeriods.get(index);
    if (current && current.epoch === epoch) return current.period;
    const period = ++periodSeq;
    runningPeriods.set(index, { epoch, period });
    return period;
  }

  /** @param {number} index @param {number} epoch */
  function attemptSeqFor(index, epoch) {
    return attemptSeqs.get(`${epoch}:${index}`) || 0;
  }

  /** @param {number} index @param {number} epoch */
  function attemptActive(index, epoch) {
    return (activeAttempts.get(`${epoch}:${index}`) || 0) > 0;
  }

  /** @param {number} index */
  function clearDeviceRetry(index) {
    const pending = deviceRetryTimers.get(index);
    if (!pending) return;
    clearTimeout(pending.timer);
    deviceRetryTimers.delete(index);
  }

  function clearAllDeviceRetries() {
    for (const pending of deviceRetryTimers.values()) clearTimeout(pending.timer);
    deviceRetryTimers.clear();
  }

  /**
   * @param {number} index
   * @param {number} epoch
   * @param {{ epoch: number, connectionSession: number, runningPeriod: number, attemptSeq: number }} context
   * @param {number} token
   * @param {number} delay
   */
  function scheduleDeviceRetry(index, epoch, context, token, delay) {
    clearDeviceRetry(index);
    const timer = setTimeout(() => {
      const pending = deviceRetryTimers.get(index);
      if (!pending || pending.timer !== timer) return;
      deviceRetryTimers.delete(index);
      if (!alive) return;
      if (deviceTokens.get(index) !== token) return;
      if (!devicesContextValid(context, index, epoch)) return;
      const entry = entryFor(devices, index, epoch);
      if (!entry || entry.status !== 'waiting') return;
      if (!effectiveRunningFor(index, epoch)) return;
      if (viewState.connection !== 'ready' || viewState.ready !== true) return;
      void loadDevices(index, { force: true, retry: true });
    }, delay);
    deviceRetryTimers.set(index, { ...context, token, timer });
  }

  /** @param {number} index @param {number} epoch */
  function invalidateDevices(index, epoch) {
    void epoch;
    clearDeviceRetry(index);
    if (devices[index]) {
      const next = { ...devices };
      delete next[index];
      devices = next;
    }
    deviceTokens.set(index, ++deviceSeq);
  }

  /** @param {any} entry @param {number} index @param {number} epoch */
  function devicesContextValid(entry, index, epoch) {
    if (!entry || entry.epoch !== epoch) return false;
    if (entry.connectionSession !== linkSession) return false;
    const rp = runningPeriods.get(index);
    if (!rp || rp.epoch !== epoch || entry.runningPeriod !== rp.period) return false;
    if (entry.attemptSeq !== attemptSeqFor(index, epoch)) return false;
    return true;
  }

  /** @param {number} index @param {number} epoch */
  function visibleDeviceEntry(index, epoch) {
    const entry = entryFor(devices, index, epoch);
    if (!entry) return null;
    if (entry.epoch !== epoch) return null;
    if (entry.connectionSession !== linkSession) return null;
    const rp = runningPeriods.get(index);
    if (!rp || rp.epoch !== epoch || entry.runningPeriod !== rp.period) return null;
    if (!effectiveRunningFor(index, epoch)) return null;
    if (entry.attemptSeq === attemptSeqFor(index, epoch)) return entry;
    // While an unpair attempt is running, keep a non-empty known list visible
    // with its actions disabled; an empty list is never shown as fact.
    if (
      attemptActive(index, epoch) &&
      entry.status === 'known' &&
      entry.devices.length > 0
    ) {
      return entry;
    }
    return null;
  }

  /**
   * @param {number} index
   * @param {number} epoch
   * @param {{ keepList?: boolean }} [options]
   */
  function beginDeviceAttempt(index, epoch, options = {}) {
    const key = `${epoch}:${index}`;
    const previousSeq = attemptSeqFor(index, epoch);
    attemptSeqCounter += 1;
    attemptSeqs.set(key, attemptSeqCounter);
    activeAttempts.set(key, (activeAttempts.get(key) || 0) + 1);
    const existing = entryFor(devices, index, epoch);
    const keepList =
      options.keepList === true &&
      existing &&
      existing.status === 'known' &&
      existing.devices.length > 0 &&
      existing.connectionSession === linkSession &&
      existing.attemptSeq === previousSeq;
    if (keepList) {
      deviceTokens.set(index, ++deviceSeq);
    } else {
      invalidateDevices(index, epoch);
    }
    return attemptSeqCounter;
  }

  /** @param {number} index @param {number} epoch */
  function endDeviceAttempt(index, epoch) {
    const key = `${epoch}:${index}`;
    const active = Math.max(0, (activeAttempts.get(key) || 0) - 1);
    if (active === 0) activeAttempts.delete(key);
    else activeAttempts.set(key, active);
    if (!alive || !sameInstance(index, epoch)) return;
    if (!effectiveRunningFor(index, epoch)) return;
    if (viewState.connection !== 'ready' || viewState.ready !== true) return;
    void loadDevices(index, { force: true });
  }

  /**
   * @param {number} index
   * @param {{ force?: boolean }} [options]
   * @returns {Promise<void>}
   */
  async function loadDevices(index, options = {}) {
    if (!alive) return;
    const epoch = epochOf(index);
    if (!sameInstance(index, epoch)) return;
    if (viewState.connection !== 'ready' || viewState.ready !== true) return;
    if (!effectiveRunningFor(index, epoch)) return;
    if (attemptActive(index, epoch)) return;
    const period = ensureRunningPeriod(index, epoch);
    const attemptSeq = attemptSeqFor(index, epoch);
    const session = linkSession;
    const existing = entryFor(devices, index, epoch);
    const retryingWaiting =
      options.retry === true &&
      existing !== null &&
      devicesContextValid(existing, index, epoch) &&
      existing.status === 'waiting';
    if (
      !options.force &&
      existing &&
      devicesContextValid(existing, index, epoch) &&
      (existing.status === 'loading' ||
        existing.status === 'waiting' ||
        existing.status === 'known' ||
        (existing.status === 'unknown' && existing.error))
    ) {
      return;
    }
    clearDeviceRetry(index);
    const token = ++deviceSeq;
    deviceTokens.set(index, token);
    const askedAt = Date.now();
    const waitingSince =
      retryingWaiting && typeof existing?.waitingSince === 'number'
        ? existing.waitingSince
        : askedAt;
    if (!retryingWaiting) {
      devices = {
        ...devices,
        [index]: {
          epoch,
          connectionSession: session,
          runningPeriod: period,
          attemptSeq,
          status: 'loading',
          devices: [],
          error: null,
          waitingSince: null,
        },
      };
    }
    const context = {
      epoch,
      connectionSession: session,
      runningPeriod: period,
      attemptSeq,
    };
    try {
      const result = await bridge.request({ op: 'devices', console: index });
      if (!alive || epochOf(index) !== epoch || deviceTokens.get(index) !== token) return;
      if (!devicesContextValid(context, index, epoch)) return;
      if (!effectiveRunningFor(index, epoch)) return;
      const normalized = normalizeDevices(result);
      if (normalized.unreadable > 0) {
        devices = {
          ...devices,
          [index]: {
            ...context,
            status: 'unknown',
            devices: normalized.devices,
            error: {
              code: 'unreadable_device_list',
              message: `${normalized.unreadable} unreadable device record(s)`,
            },
            waitingSince: null,
          },
        };
        return;
      }
      devices = {
        ...devices,
        [index]: {
          ...context,
          status: 'known',
          devices: normalized.devices,
          error: null,
          waitingSince: null,
        },
      };
      clearMootUnpairError(index, epoch, normalized.devices);
    } catch (err) {
      if (!alive || epochOf(index) !== epoch || deviceTokens.get(index) !== token) return;
      if (!devicesContextValid(context, index, epoch)) return;
      const error = normalizeError(err);
      if (isSunshineUnavailable(error)) {
        const now = Date.now();
        const delay = nextDevicesRetryDelay(waitingSince, now);
        if (delay !== null) {
          devices = {
            ...devices,
            [index]: {
              ...context,
              status: 'waiting',
              devices: [],
              error: null,
              waitingSince,
            },
          };
          scheduleDeviceRetry(index, epoch, context, token, delay);
          return;
        }
      }
      devices = {
        ...devices,
        [index]: {
          ...context,
          status: 'unknown',
          devices: [],
          error,
          waitingSince: null,
        },
      };
    }
  }

  $effect(() => {
    const ready = viewState.connection === 'ready' && viewState.ready === true;
    void linkSession;
    void instanceTick;
    void feedback;
    const list = viewState.consoles || [];
    trackConsoleInstances(list);
    observeRunningConsoles(list);
    for (const raw of list) {
      const index = raw.index;
      const epoch = epochOf(index);
      if (!effectiveRunningFor(index, epoch)) continue;
      if (attemptActive(index, epoch)) continue;
      if (!ready) continue;
      const entry = entryFor(devices, index, epoch);
      if (!entry || !devicesContextValid(entry, index, epoch)) {
        void loadDevices(index, { force: true });
      } else if (entry.status === 'unknown' && !entry.error) {
        void loadDevices(index, { force: true });
      }
    }
  });

  /** @param {any} item @param {HTMLButtonElement | null} button */
  function onPower(item, button) {
    if (dialogOpen) return;
    const entry = feedbackFor(item.index);
    if (entry.busy || entry.syncing) return;
    if (isTransitional(item)) return;
    if (item.running) {
      if (hasOpenSession(item)) {
        requestStopConfirmation(item, button);
        return;
      }
      void executePower(item, 'stop', button, {});
      return;
    }
    void executePower(item, 'start', button, {});
  }

  /** @param {any} item @param {HTMLButtonElement | null} button */
  function requestStopConfirmation(item, button) {
    const index = item.index;
    const epoch = epochOf(index);
    const trigger = button && button.isConnected ? button : null;
    openConfirm({
      kicker: 'Apagar consola',
      confirmLabel: 'Sí, apagar',
      cancelLabel: 'Cancelar',
      danger: true,
      title: (state) => confirmTitle(state, index),
      body: (state) => confirmMessage(state, index),
      valid: (state) => {
        if (!canConfirmStop(state, index)) return false;
        if (!(state.consoles || []).some((entry) => entry.index === index)) return false;
        if (epochOf(index) !== epoch) return false;
        const entry = feedbackFor(index);
        return !entry.busy && !entry.syncing;
      },
      onConfirm: () => acceptStop(index, epoch),
      onCancel: () => void restoreDialogFocus(trigger),
    });
  }

  /** @param {number} index @param {number} epoch */
  function acceptStop(index, epoch) {
    if (!sameInstance(index, epoch)) return;
    const item = (viewState.consoles || []).find((entry) => entry.index === index);
    if (!item || !item.running || !hasOpenSession(item) || isTransitional(item)) return;
    const entry = feedbackFor(index);
    if (entry.busy || entry.syncing) return;
    void executePower(item, 'stop', null, { focusAfterIndex: index });
  }

  /** @param {any} item */
  function sessionSignature(item) {
    const session = sessionOf(item);
    if (!session) return '';
    const game =
      session.game && typeof session.game === 'object'
        ? {
            source: session.game.source ?? null,
            id: session.game.id ?? null,
            name: session.game.name ?? null,
            state: session.game.state ?? null,
            stage: session.game.stage ?? null,
            progress: session.game.progress ?? null,
          }
        : null;
    return JSON.stringify({
      state: session.state ?? null,
      profile: session.profile ?? null,
      profiles: Array.isArray(session.profiles) ? session.profiles : null,
      game,
    });
  }

  /** @param {number} index @param {number} epoch */
  function restartFacts(index, epoch) {
    const item = (viewState.consoles || []).find((entry) => entry.index === index);
    const rp = runningPeriods.get(index);
    const entry = feedbackFor(index);
    return {
      index,
      epoch,
      connectionSession: linkSession,
      ready: viewState.connection === 'ready' && viewState.ready === true,
      exists: Boolean(item),
      consoleName: item?.name ?? '',
      port: item?.port ?? null,
      running: Boolean(item && item.running === true),
      runningPeriod: rp && rp.epoch === epoch ? rp.period : null,
      session: item ? sessionSignature(item) : '',
      busy: entry.busy !== null || entry.syncing,
    };
  }

  /**
   * @param {any} expected
   * @param {any} state
   */
  function restartFactsValid(expected, state) {
    if (!expected) return false;
    if (!(state && state.connection === 'ready' && state.ready === true)) return false;
    if (!expected.ready || !expected.exists || !expected.running || !expected.session) return false;
    if (linkSession !== expected.connectionSession) return false;
    if (epochOf(expected.index) !== expected.epoch) return false;
    const item = (state.consoles || []).find((entry) => entry.index === expected.index);
    if (!item || item.running !== true) return false;
    if ((item.name ?? '') !== expected.consoleName || item.port !== expected.port) return false;
    if (isTransitional(item)) return false;
    const rp = runningPeriods.get(expected.index);
    if (!rp || rp.epoch !== expected.epoch || rp.period !== expected.runningPeriod) return false;
    const entry = feedbackFor(expected.index);
    const busy = entry.busy !== null || entry.syncing;
    if (busy !== expected.busy) return false;
    if (sessionSignature(item) !== expected.session) return false;
    return true;
  }

  /** @param {any} item @param {HTMLButtonElement | null} button */
  function requestRestart(item, button) {
    if (dialogOpen) return;
    const index = item.index;
    const epoch = epochOf(index);
    const entry = feedbackFor(index);
    if (entry.busy || entry.syncing) return;
    if (!sameInstance(index, epoch)) return;
    if (!item.running || isTransitional(item)) return;
    const current = (viewState.consoles || []).find((row) => row.index === index);
    if (!current || !current.running) return;
    if (!hasOpenSession(current)) {
      void executeRestart(current, button, {});
      return;
    }
    const facts = restartFacts(index, epoch);
    if (!facts.ready || !facts.running || !facts.session || facts.busy) return;
    const triggerEl = button && button.isConnected ? button : null;
    openConfirm({
      kicker: 'Reiniciar consola',
      confirmLabel: 'Sí, reiniciar',
      cancelLabel: 'Cancelar',
      danger: true,
      title: (state) => restartConfirmTitle(state, index),
      body: (state) => restartConfirmMessage(state, index),
      valid: (state) => restartFactsValid(facts, state),
      onConfirm: () => acceptRestart(index, epoch, facts),
      onCancel: () => void restoreDialogFocus(triggerEl),
    });
  }

  /** @param {number} index @param {number} epoch @param {any} facts */
  function acceptRestart(index, epoch, facts) {
    if (!restartFactsValid(facts, viewState)) return;
    const item = (viewState.consoles || []).find((entry) => entry.index === index);
    if (!item || !item.running || !hasOpenSession(item) || isTransitional(item)) return;
    const entry = feedbackFor(index);
    if (entry.busy || entry.syncing) return;
    void executeRestart(item, null, { focusAfterIndex: index });
  }

  /**
   * @param {any} item
   * @param {HTMLButtonElement | null} button
   * @param {{ focusAfterIndex?: number }} options
   */
  async function executeRestart(item, button, options = {}) {
    if (!alive) return;
    const index = item.index;
    const epoch = epochOf(index);
    const currentEntry = feedbackFor(index);
    if (currentEntry.busy || currentEntry.syncing) return;
    if (!sameInstance(index, epoch)) return;
    if (!item.running || isTransitional(item)) return;
    const token = ++actionSeq;
    const hadFocus = Boolean(button && document.activeElement === button);
    const focusAfter = options.focusAfterIndex ?? null;
    updateFeedback(index, epoch, undefined, {
      token,
      busy: 'restart',
      lastAction: 'restart',
      error: null,
      warnings: [],
      syncing: false,
      confirmedRunning: null,
    });
    announce(`Reiniciando ${item.name}…`);
    if (focusAfter !== null) {
      await tick();
      if (alive && !dialogOpen) focusCard(focusAfter);
    }

    try {
      await bridge.request({ op: 'stop_console', console: index });
    } catch (stopErr) {
      if (!alive) return;
      if (!sameInstance(index, epoch)) {
        if (focusAfter !== null) await restorePowerFocus(index, epoch, button, hadFocus, focusAfter);
        return;
      }
      if (feedbackFor(index).token !== token) return;
      const current = (viewState.consoles || []).find((entry) => entry.index === index);
      if (!current) return;
      const error = normalizeError(stopErr);
      updateFeedback(index, epoch, token, {
        busy: null,
        error,
        warnings: [],
        syncing: false,
        confirmedRunning: null,
        lastAction: 'restart',
      });
      announce(
        error.code === 'timeout'
          ? `Tiempo de espera agotado al reiniciar ${current.name}`
          : `No se pudo reiniciar ${current.name}: ${error.message}`,
      );
      if (store && (viewState.connection === 'ready' || viewState.connection === 'rebuilding')) {
        void store.refreshFresh('status').catch(() => {});
        void store.refreshFresh('consoles').catch(() => {});
      }
      await restorePowerFocus(index, epoch, button, hadFocus, focusAfter);
      return;
    }

    if (!alive) return;
    if (!sameInstance(index, epoch)) {
      if (focusAfter !== null) await restorePowerFocus(index, epoch, button, hadFocus, focusAfter);
      return;
    }
    if (feedbackFor(index).token !== token) return;

    // The stop succeeded: the console is off while the start request runs.
    runningPeriods.delete(index);
    invalidateDevices(index, epoch);
    updateFeedback(index, epoch, token, {
      confirmedRunning: false,
      confirmedRevision: consolesRevision,
    });
    await tick();

    let result;
    try {
      result = await bridge.request({ op: 'start_console', console: index });
    } catch (startErr) {
      if (!alive) return;
      if (!sameInstance(index, epoch)) {
        if (focusAfter !== null) await restorePowerFocus(index, epoch, button, hadFocus, focusAfter);
        return;
      }
      if (feedbackFor(index).token !== token) return;
      const error = normalizeError(startErr);
      if (error.code === 'console_already_running') {
        // Another client started it between our stop and start: the console
        // is running again, which is what this restart asked for.
        result = { console: index, running: true, warnings: [] };
      } else {
        const current = (viewState.consoles || []).find((entry) => entry.index === index);
        if (!current) return;
        updateFeedback(index, epoch, token, {
          busy: null,
          error,
          warnings: [],
          syncing: false,
          confirmedRunning: false,
          confirmedRevision: consolesRevision,
          lastAction: 'restart_start',
        });
        announce(
          error.code === 'timeout'
            ? `Se apagó ${current.name}, pero no se sabe si volvió a encender`
            : `Se apagó ${current.name}, pero no se pudo volver a encender: ${error.message}`,
        );
        if (store && (viewState.connection === 'ready' || viewState.connection === 'rebuilding')) {
          void store.refreshFresh('status').catch(() => {});
          void store.refreshFresh('consoles').catch(() => {});
        }
        await restorePowerFocus(index, epoch, button, hadFocus, focusAfter);
        return;
      }
    }

    if (!alive) return;
    if (!sameInstance(index, epoch)) {
      if (focusAfter !== null) await restorePowerFocus(index, epoch, button, hadFocus, focusAfter);
      return;
    }
    if (feedbackFor(index).token !== token) return;
    const current = (viewState.consoles || []).find((entry) => entry.index === index);
    if (!current) return;
    const shaped =
      result && typeof result === 'object' ? /** @type {Record<string, unknown>} */ (result) : {};
    const running = typeof shaped.running === 'boolean' ? shaped.running : true;
    const warnings = Array.isArray(shaped.warnings)
      ? shaped.warnings.filter((warning) => typeof warning === 'string' && warning.length > 0)
      : [];
    runningPeriods.delete(index);
    invalidateDevices(index, epoch);
    updateFeedback(index, epoch, token, {
      busy: null,
      error: null,
      warnings,
      syncing: running !== null,
      confirmedRunning: running,
      confirmedRevision: running === null ? null : consolesRevision,
    });
    announce(`${current.name} reiniciada`);
    let refreshed = true;
    if (store && (viewState.connection === 'ready' || viewState.connection === 'rebuilding')) {
      void store.refreshFresh('status').catch(() => {});
      const consolesRefresh = store.refreshFresh('consoles');
      refreshed = await waitBounded(consolesRefresh, POWER_SYNC_TIMEOUT_MS);
      if (!refreshed) {
        void consolesRefresh.then(
          (applied) => {
            if (applied !== true) return;
            if (!alive || !sameInstance(index, epoch)) return;
            if (feedbackFor(index).token !== token) return;
            updateFeedback(index, epoch, token, { confirmedRunning: null });
          },
          () => {},
        );
      }
    }
    if (!alive || !sameInstance(index, epoch)) return;
    if (feedbackFor(index).token !== token) return;
    updateFeedback(index, epoch, token, {
      syncing: false,
      ...(refreshed ? { confirmedRunning: null } : {}),
    });
    await restorePowerFocus(index, epoch, button, hadFocus, focusAfter);
  }

  /** @param {HTMLButtonElement | null} trigger */
  async function restoreDialogFocus(trigger) {
    await tick();
    if (!alive || dialogOpen) return;
    if (trigger && trigger.isConnected && !trigger.disabled) trigger.focus();
  }

  /** @param {number} index */
  function focusCard(index) {
    const element = document.querySelector(`[data-console-index="${index}"]`);
    if (element instanceof HTMLElement) element.focus();
  }

  /** @param {number} index */
  function powerButtonFor(index) {
    const element = document.querySelector(`[data-power-index="${index}"]`);
    return element instanceof HTMLButtonElement && !element.disabled ? element : null;
  }

  /** @param {number} goneIndex */
  function neighbourPowerButton(goneIndex) {
    const list = [...(viewState.consoles || [])].sort((a, b) => a.index - b.index);
    const higher = list.find((item) => item.index > goneIndex);
    const lower = [...list].reverse().find((item) => item.index < goneIndex);
    const target = higher || lower;
    if (target) return powerButtonFor(target.index);
    const create = document.querySelector('[data-create-console]');
    return create instanceof HTMLButtonElement && !create.disabled ? create : null;
  }

  /** @param {number} index */
  function focusLostForCard(index) {
    const active = document.activeElement;
    if (
      active === null ||
      active === document.body ||
      active === document.documentElement
    ) {
      return true;
    }
    const card = document.querySelector(`[data-console-index="${index}"]`);
    return Boolean(card && active === card);
  }

  /**
   * @param {Promise<unknown>} promise
   * @param {number} ms
   * @returns {Promise<boolean>} true only when the promise applied its answer before the bound
   */
  function waitBounded(promise, ms) {
    return new Promise((resolve) => {
      let settled = false;
      const finish = (value) => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        resolve(value);
      };
      const timer = setTimeout(() => finish(false), ms);
      Promise.resolve(promise).then(
        (value) => finish(value === true),
        () => finish(false),
      );
    });
  }

  /**
   * @param {any} item
   * @param {'start' | 'stop'} action
   * @param {HTMLButtonElement | null} button
   * @param {{ focusAfterIndex?: number }} options
   */
  async function executePower(item, action, button, options = {}) {
    const index = item.index;
    const epoch = epochOf(index);
    const currentEntry = feedbackFor(index);
    if (currentEntry.busy || currentEntry.syncing) return;
    if (!sameInstance(index, epoch)) return;
    const token = ++actionSeq;
    const hadFocus = Boolean(button && document.activeElement === button);
    const focusAfter = options.focusAfterIndex ?? null;
    updateFeedback(index, epoch, undefined, {
      token,
      busy: action,
      lastAction: action,
      error: null,
      warnings: [],
      syncing: false,
      confirmedRunning: null,
    });
    announce(action === 'start' ? `Encendiendo ${item.name}…` : `Apagando ${item.name}…`);
    if (focusAfter !== null) {
      await tick();
      if (alive && !dialogOpen) focusCard(focusAfter);
    }
    try {
      const result = await bridge.request({
        op: action === 'start' ? 'start_console' : 'stop_console',
        console: index,
      });
      if (!alive) return;
      if (!sameInstance(index, epoch)) {
        if (focusAfter !== null) await restorePowerFocus(index, epoch, button, hadFocus, focusAfter);
        return;
      }
      if (feedbackFor(index).token !== token) return;
      const current = (viewState.consoles || []).find((entry) => entry.index === index);
      if (!current) return;
      const shaped =
        result && typeof result === 'object' ? /** @type {Record<string, unknown>} */ (result) : {};
      const running = typeof shaped.running === 'boolean' ? shaped.running : null;
      const warnings =
        action === 'start' && Array.isArray(shaped.warnings)
          ? shaped.warnings.filter((warning) => typeof warning === 'string' && warning.length > 0)
          : [];
      updateFeedback(index, epoch, token, {
        busy: null,
        error: null,
        warnings,
        syncing: running !== null,
        confirmedRunning: running,
        confirmedRevision: running === null ? null : consolesRevision,
      });
      if (action === 'start') invalidateDevices(index, epoch);
      if (action === 'stop') clearPairingSuccessNotice(index);
      announce(action === 'start' ? `${current.name} encendida` : `${current.name} apagada`);
      let refreshed = true;
      if (store && (viewState.connection === 'ready' || viewState.connection === 'rebuilding')) {
        void store.refreshFresh('status').catch(() => {});
        const consolesRefresh = store.refreshFresh('consoles');
        refreshed = await waitBounded(consolesRefresh, POWER_SYNC_TIMEOUT_MS);
        if (!refreshed) {
          void consolesRefresh.then(
            (applied) => {
              if (applied !== true) return;
              if (!alive || !sameInstance(index, epoch)) return;
              if (feedbackFor(index).token !== token) return;
              updateFeedback(index, epoch, token, { confirmedRunning: null });
            },
            () => {},
          );
        }
      }
      if (!alive || !sameInstance(index, epoch)) return;
      if (feedbackFor(index).token !== token) return;
      updateFeedback(index, epoch, token, {
        syncing: false,
        ...(refreshed ? { confirmedRunning: null } : {}),
      });
      await restorePowerFocus(index, epoch, button, hadFocus, focusAfter);
    } catch (err) {
      if (!alive) return;
      if (!sameInstance(index, epoch)) {
        if (focusAfter !== null) await restorePowerFocus(index, epoch, button, hadFocus, focusAfter);
        return;
      }
      if (feedbackFor(index).token !== token) return;
      const current = (viewState.consoles || []).find((entry) => entry.index === index);
      if (!current) return;
      const error = normalizeError(err);
      updateFeedback(index, epoch, token, {
        busy: null,
        error,
        warnings: [],
        syncing: false,
        confirmedRunning: null,
      });
      announce(
        error.code === 'timeout'
          ? `${action === 'start' ? 'Tiempo de espera agotado al encender' : 'Tiempo de espera agotado al apagar'} ${current.name}`
          : `${action === 'start' ? 'No se pudo encender' : 'No se pudo apagar'} ${current.name}: ${error.message}`,
      );
      if (store && (viewState.connection === 'ready' || viewState.connection === 'rebuilding')) {
        void store.refreshFresh('status').catch(() => {});
        void store.refreshFresh('consoles').catch(() => {});
      }
      await restorePowerFocus(index, epoch, button, hadFocus, focusAfter);
    }
  }

  /**
   * @param {number} index
   * @param {number} epoch
   * @param {HTMLButtonElement | null} button
   * @param {boolean} hadFocus
   * @param {number | null} focusAfter
   */
  async function restorePowerFocus(index, epoch, button, hadFocus, focusAfter) {
    await tick();
    if (!alive || dialogOpen) return;
    if (focusAfter !== null) {
      if (!focusLostForCard(focusAfter) && document.activeElement !== null) {
        const card = document.querySelector(`[data-console-index="${focusAfter}"]`);
        if (!card || document.activeElement !== card) {
          if (document.activeElement !== document.body) return;
        }
      }
      const target = sameInstance(focusAfter, epoch)
        ? powerButtonFor(focusAfter)
        : neighbourPowerButton(focusAfter);
      if (target) target.focus();
      return;
    }
    if (!hadFocus) return;
    const candidate = button && button.isConnected ? button : powerButtonFor(index);
    if (
      !shouldRestoreFocus({
        hadFocus,
        dialogOpen,
        button: candidate,
        activeElement: document.activeElement,
      })
    ) {
      return;
    }
    candidate?.focus();
  }

  /**
   * @param {{ name: string }} payload
   */
  async function createConsole(payload) {
    if (!alive) return { ok: true };
    if (createInFlight) return { ok: true };
    if (createOutcomePending) {
      return {
        ok: false,
        error: {
          field: 'form',
          title: 'Comprobando la lista de consolas',
          body: 'Espera a que se actualice la lista de consolas antes de crear otra.',
          code: null,
        },
      };
    }
    createInFlight = true;
    const token = ++createSeq;
    const before = new Set((viewState.consoles || []).map((item) => item.index));
    try {
      const result = await bridge.request({
        op: 'add_console',
        name: payload.name ? payload.name : null,
      });
      if (!alive || token !== createSeq) return { ok: true };
      const created = parseCreatedConsole(result);
      if (!created) {
        startUnknownCreate(token, before);
        return { ok: false, error: createUnreadableConsoleError() };
      }
      createOpen = false;
      announce(`Consola ${created.name || created.index} creada en el puerto ${created.port}`);
      if (store && viewState.connection === 'ready') {
        store.invalidate('consoles');
        await store.refreshFresh('consoles');
        if (!alive) return { ok: true };
        if ((viewState.consoles || []).some((item) => item.index === created.index)) {
          setupCreatedConsole(created);
          return { ok: true };
        }
      }
      createdPending = { ...created, token };
      return { ok: true };
    } catch (err) {
      if (!alive) return { ok: true };
      const error = createConsoleError(normalizeError(err));
      if (error.unknownOutcome) startUnknownCreate(token, before);
      return { ok: false, error };
    } finally {
      createInFlight = false;
    }
  }

  function currentConnectionKey() {
    return `${viewState.connection}:${viewState.ready ? '1' : '0'}`;
  }

  /** @param {number} token @param {Set<number>} before */
  function startUnknownCreate(token, before) {
    const pending = { token, before, connectionKey: currentConnectionKey() };
    unknownCreate = pending;
    createOutcomePending = true;
    if (!store) {
      createOutcomePending = false;
      unknownCreate = null;
      return;
    }
    if (viewState.connection === 'ready' || viewState.connection === 'rebuilding') {
      void checkUnknownCreate(pending);
    }
  }

  /** @param {UnknownCreate} pending */
  async function checkUnknownCreate(pending) {
    if (!store || unknownCreate !== pending || unknownChecking) return;
    if (viewState.connection !== 'ready' && viewState.connection !== 'rebuilding') return;
    unknownChecking = true;
    try {
      store.invalidate('consoles');
      const applied = await store.refreshFresh('consoles');
      if (!alive || unknownCreate !== pending) return;
      const found = (viewState.consoles || []).find((item) => !pending.before.has(item.index));
      if (found) {
        finishUnknownCreate(pending, found);
        return;
      }
      if (applied) {
        unknownCreate = null;
        createOutcomePending = false;
      }
    } finally {
      unknownChecking = false;
    }
  }

  /** @param {UnknownCreate} pending @param {any} item */
  function finishUnknownCreate(pending, item) {
    if (unknownCreate !== pending) return;
    unknownCreate = null;
    createOutcomePending = false;
    createOpen = false;
    announce(`Consola ${item.name || item.index} creada en el puerto ${item.port}`);
    setupCreatedConsole({
      index: item.index,
      name: typeof item.name === 'string' ? item.name : '',
      port: item.port,
    });
  }

  function refreshUnknownCreate() {
    if (!canCheckUnknownCreate()) {
      announce('Sin conexión con el servicio: la lista se actualizará cuando vuelva la conexión');
      return;
    }
    const pending = unknownCreate;
    if (!pending) {
      retryCreatedList();
      return;
    }
    void checkUnknownCreate(pending);
  }

  function canCheckUnknownCreate() {
    return viewState.connection === 'ready' || viewState.connection === 'rebuilding';
  }

  $effect(() => {
    const pending = unknownCreate;
    if (!pending) return;
    const found = (viewState.consoles || []).find((item) => !pending.before.has(item.index));
    if (found) {
      finishUnknownCreate(pending, found);
      return;
    }
    const key = currentConnectionKey();
    if (key === pending.connectionKey) return;
    pending.connectionKey = key;
    if (viewState.connection === 'ready' && viewState.ready === true) {
      void checkUnknownCreate(pending);
    }
  });

  /** @param {{ index: number, name: string, port: number }} created */
  function setupCreatedConsole(created) {
    const index = created.index;
    const epoch = epochOf(index);
    firewalls = {
      ...firewalls,
      [index]: { epoch, status: 'pending', error: null, token: 0, setupComplete: false },
    };
    runningPeriods.delete(index);
    invalidateDevices(index, epoch);
    clearNotice(index);
  }

  $effect(() => {
    const pending = createdPending;
    if (!pending) return;
    const item = (viewState.consoles || []).find((entry) => entry.index === pending.index);
    if (!item) return;
    createOpen = false;
    setupCreatedConsole(pending);
    createdPending = null;
  });

  function retryCreatedList() {
    if (!store || viewState.connection !== 'ready') return;
    store.invalidate('consoles');
    void store.refreshFresh('consoles');
  }

  /** @param {number} index */
  function toggleFirewallOpen(index, button) {
    if (dialogOpen) return;
    const epoch = epochOf(index);
    const entry = entryFor(firewalls, index, epoch);
    if (entry && entry.status === 'opening') return;
    void openFirewall(index, epoch, button);
  }

  /** @param {number} index @param {number} epoch @param {HTMLButtonElement | null} button */
  async function openFirewall(index, epoch, button) {
    if (!alive || !sameInstance(index, epoch)) return;
    const entry = entryFor(firewalls, index, epoch);
    if (entry && entry.status === 'opening') return;
    const token = ++firewallSeq;
    const item = (viewState.consoles || []).find((current) => current.index === index);
    const setupComplete = entry?.setupComplete === true;
    const factSeq = nextFirewallFactSeq();
    clearFirewallFacts([index], factSeq);
    firewalls = {
      ...firewalls,
      [index]: { epoch, status: 'opening', error: null, token, setupComplete },
    };
    announce(
      `Abriendo el firewall de ${item?.name || `consola ${index}`}. Te pedirá la contraseña de tu usuario.`,
    );
    try {
      await bridge.openFirewall(index);
      if (!alive || !sameInstance(index, epoch)) return;
      const current = entryFor(firewalls, index, epoch);
      if (!current || current.token !== token) return;
      firewalls = {
        ...firewalls,
        [index]: { epoch, status: 'open', error: null, token, setupComplete: current.setupComplete === true },
      };
      setFirewallFact(index, { state: 'open', checkedAt: Date.now() }, factSeq);
      announce(`Firewall abierto para ${item?.name || `consola ${index}`}`);
    } catch (err) {
      if (!alive || !sameInstance(index, epoch)) return;
      const current = entryFor(firewalls, index, epoch);
      if (!current || current.token !== token) return;
      const error = normalizeError(err);
      firewalls = {
        ...firewalls,
        [index]: { epoch, status: 'needs', error, token, setupComplete: current.setupComplete === true },
      };
      announce(`No se pudo abrir el firewall de ${item?.name || `consola ${index}`}`);
    }
  }

  /** @param {number} index @param {number} epoch */
  function markSetupComplete(index, epoch) {
    if (!alive || !sameInstance(index, epoch)) return;
    const current = entryFor(firewalls, index, epoch);
    if (!current || current.setupComplete === true) return;
    firewalls = { ...firewalls, [index]: { ...current, setupComplete: true } };
  }

  $effect(() => {
    void instanceTick;
    void linkSession;
    void devices;
    for (const raw of viewState.consoles || []) {
      const index = raw.index;
      const epoch = epochOf(index);
      const entry = visibleDeviceEntry(index, epoch);
      if (entry && entry.status === 'known' && entry.devices.length > 0) {
        markSetupComplete(index, epoch);
      }
    }
    for (const key of Object.keys(notices)) {
      const index = Number(key);
      const entry = notices[key];
      if (!entry?.notice?.pairingSuccess) continue;
      if (entry.epoch !== epochOf(index) || !effectiveRunningFor(index, epochOf(index))) {
        clearPairingSuccessNotice(index);
        continue;
      }
      const dev = visibleDeviceEntry(index, epochOf(index));
      if (dev && dev.status === 'known' && dev.devices.length === 0) {
        clearPairingSuccessNotice(index);
      }
    }
  });

  /** @param {number} index */
  function skipFirewallNow(index) {
    const epoch = epochOf(index);
    const entry = entryFor(firewalls, index, epoch);
    if (!entry || entry.status !== 'pending') return;
    firewalls = {
      ...firewalls,
      [index]: {
        epoch,
        status: 'needs',
        error: null,
        token: entry.token,
        setupComplete: entry.setupComplete === true,
      },
    };
  }

  // ---- Devices / unpair ----

  /** @param {any[]} list */
  function deviceSignature(list) {
    return (Array.isArray(list) ? list : [])
      .map(
        (device) =>
          `${device.uuid ?? ''}\u0000${device.name ?? ''}\u0000${device.enabled === false ? '0' : '1'}`,
      )
      .join('\u0001');
  }

  /** @param {number} index @param {number} epoch */
  function unpairFacts(index, epoch) {
    const item = (viewState.consoles || []).find((entry) => entry.index === index);
    const entry = visibleDeviceEntry(index, epoch);
    const rp = runningPeriods.get(index);
    return {
      index,
      epoch,
      connectionSession: linkSession,
      ready: viewState.connection === 'ready' && viewState.ready === true,
      exists: Boolean(item),
      consoleName: item?.name ?? '',
      port: item?.port ?? null,
      running: Boolean(item && item.running === true),
      runningPeriod: rp && rp.epoch === epoch ? rp.period : null,
      devices: entry && entry.status === 'known' ? deviceSignature(entry.devices) : null,
      busy: Boolean(unpairFor(index).busyUuid),
    };
  }

  /**
   * @param {any} expected
   * @param {any} state
   */
  function unpairFactsValid(expected, state) {
    if (!expected) return false;
    if (!(state && state.connection === 'ready' && state.ready === true)) return false;
    if (!expected.ready || !expected.exists || !expected.running) return false;
    if (linkSession !== expected.connectionSession) return false;
    if (epochOf(expected.index) !== expected.epoch) return false;
    const item = (state.consoles || []).find((entry) => entry.index === expected.index);
    if (!item || item.running !== true) return false;
    if ((item.name ?? '') !== expected.consoleName || item.port !== expected.port) return false;
    const rp = runningPeriods.get(expected.index);
    if (!rp || rp.epoch !== expected.epoch || rp.period !== expected.runningPeriod) return false;
    if (Boolean(unpairFor(expected.index).busyUuid) !== expected.busy) return false;
    const entry = visibleDeviceEntry(expected.index, expected.epoch);
    if (!entry || entry.status !== 'known') return false;
    if (deviceSignature(entry.devices) !== expected.devices) return false;
    return true;
  }

  /** @param {number} index @param {HTMLButtonElement | null} trigger */
  function requestUnpair(index, device, trigger) {
    if (dialogOpen) return;
    const epoch = epochOf(index);
    const item = (viewState.consoles || []).find((entry) => entry.index === index);
    if (!item || !item.running || !device || !device.uuid) return;
    if (unpairFor(index).busyUuid) return;
    const facts = unpairFacts(index, epoch);
    if (!facts.ready || !facts.running || facts.busy || !facts.devices) return;
    const triggerEl = trigger && trigger.isConnected ? trigger : null;
    const deviceName = device.name || 'Dispositivo';
    const uuid = device.uuid;
    const consoleName = item.name;
    openConfirm({
      kicker: 'Desemparejar dispositivo',
      confirmLabel: 'Sí, desemparejar',
      cancelLabel: 'Cancelar',
      danger: true,
      title: () => `¿Desemparejar ${deviceName} de ${consoleName}?`,
      body: () =>
        `${deviceName} dejará de poder conectarse a ${consoleName}. Para volver a usarlo tendrás que emparejarlo otra vez con un PIN. Tus perfiles, partidas y juegos no se tocan.`,
      valid: (state) => unpairFactsValid(facts, state),
      onConfirm: () => acceptUnpair(index, epoch, uuid, deviceName, consoleName, facts),
      onCancel: () => void restoreDialogFocus(triggerEl),
    });
  }

  /** @param {number} index @param {any[]} devicesList @param {HTMLButtonElement | null} trigger */
  function requestUnpairAll(index, devicesList, trigger) {
    if (dialogOpen) return;
    const epoch = epochOf(index);
    const item = (viewState.consoles || []).find((entry) => entry.index === index);
    if (!item || !item.running || !Array.isArray(devicesList) || devicesList.length === 0) return;
    if (unpairFor(index).busyUuid) return;
    const facts = unpairFacts(index, epoch);
    if (!facts.ready || !facts.running || facts.busy || !facts.devices) return;
    const triggerEl = trigger && trigger.isConnected ? trigger : null;
    const names = devicesList.map((device) => device.name || 'Dispositivo');
    const consoleName = item.name;
    openConfirm({
      kicker: 'Desemparejar dispositivos',
      confirmLabel: 'Sí, desemparejar todos',
      cancelLabel: 'Cancelar',
      danger: true,
      title: () => `¿Desemparejar todos los dispositivos de ${consoleName}?`,
      body: () =>
        `${names.join(', ')} dejarán de poder conectarse a ${consoleName}. Para volver a usarlos tendrás que emparejarlos otra vez con un PIN. Tus perfiles, partidas y juegos no se tocan.`,
      valid: (state) => unpairFactsValid(facts, state),
      onConfirm: () => acceptUnpairAll(index, epoch, names.join(', '), consoleName, facts),
      onCancel: () => void restoreDialogFocus(triggerEl),
    });
  }

  /** @param {number} index @param {number} epoch @param {string} uuid @param {string} deviceName @param {string} consoleName */
  function acceptUnpair(index, epoch, uuid, deviceName, consoleName, facts) {
    if (!unpairFactsValid(facts, viewState)) return;
    const current = visibleDeviceEntry(index, epoch);
    if (!current || current.status !== 'known' || !current.devices.some((entry) => entry.uuid === uuid)) {
      return;
    }
    void executeUnpair(index, epoch, uuid, deviceName, consoleName);
  }

  /** @param {number} index @param {number} epoch @param {string} uuid @param {string} deviceName @param {string} consoleName */
  async function executeUnpair(index, epoch, uuid, deviceName, consoleName) {
    const token = ++unpairSeq;
    setUnpair(index, epoch, { token, busyUuid: uuid, error: null });
    announce(`Desemparejando ${deviceName} de ${consoleName}…`);
    beginDeviceAttempt(index, epoch, { keepList: true });
    try {
      await bridge.request({ op: 'unpair_device', console: index, uuid });
      if (!alive || !sameInstance(index, epoch)) return;
      if (unpairFor(index).token !== token) return;
      setUnpair(index, epoch, { busyUuid: null, error: null, errorTarget: null, token });
      clearPairingSuccessNotice(index);
      announce(`${deviceName} se desemparejó de ${consoleName}`);
    } catch (err) {
      if (!alive || !sameInstance(index, epoch)) return;
      if (unpairFor(index).token !== token) return;
      const error = normalizeError(err);
      setUnpair(index, epoch, { busyUuid: null, error, errorTarget: uuid, token });
      const content = unpairErrorMessage(error);
      announce(`${content.title}: ${content.body}`);
    } finally {
      endDeviceAttempt(index, epoch);
    }
  }

  /** @param {number} index @param {number} epoch @param {string} names @param {string} consoleName */
  function acceptUnpairAll(index, epoch, names, consoleName, facts) {
    if (!unpairFactsValid(facts, viewState)) return;
    const current = visibleDeviceEntry(index, epoch);
    if (!current || current.status !== 'known' || current.devices.length === 0) return;
    void executeUnpairAll(index, epoch, names, consoleName);
  }

  /** @param {number} index @param {number} epoch @param {string} names @param {string} consoleName */
  async function executeUnpairAll(index, epoch, names, consoleName) {
    const token = ++unpairSeq;
    setUnpair(index, epoch, { token, busyUuid: '*', error: null });
    announce(`Desemparejando todos los dispositivos de ${consoleName}…`);
    beginDeviceAttempt(index, epoch, { keepList: true });
    try {
      await bridge.request({ op: 'unpair_all', console: index });
      if (!alive || !sameInstance(index, epoch)) return;
      if (unpairFor(index).token !== token) return;
      setUnpair(index, epoch, { busyUuid: null, error: null, errorTarget: null, token });
      clearPairingSuccessNotice(index);
      announce(`${names} se desemparejaron de ${consoleName}`);
    } catch (err) {
      if (!alive || !sameInstance(index, epoch)) return;
      if (unpairFor(index).token !== token) return;
      const error = normalizeError(err);
      setUnpair(index, epoch, { busyUuid: null, error, errorTarget: '*', token });
      const content = unpairErrorMessage(error);
      announce(`${content.title}: ${content.body}`);
    } finally {
      endDeviceAttempt(index, epoch);
    }
  }

  // ---- Pairing ----

  function clearPollTimer() {
    if (pollTimer !== null) {
      clearTimeout(pollTimer);
      pollTimer = null;
    }
  }

  /** @param {any} item */
  function openPairing(item) {
    if (dialogOpen) return;
    if (pairing && pairing.submitting) return;
    const epoch = epochOf(item.index);
    const entry = visibleDeviceEntry(item.index, epoch);
    if (!entry || entry.status !== 'known' || entry.devices.length > 0) return;
    const token = ++pairingSeq;
    clearPollTimer();
    pairing = {
      index: item.index,
      epoch,
      token,
      requests: [],
      unreadableRequests: 0,
      selectedId: null,
      submitting: false,
      error: null,
      startedRunning: item.running === true,
      pollTimeouts: 0,
      pollError: false,
    };
    clearNotice(item.index);
  }

  /** @param {'manual' | 'stopped' | 'connection-lost' | 'gone' | 'success'} reason */
  function closePairing(reason = 'manual') {
    const current = pairing;
    if (!current) return;
    clearPollTimer();
    pairing = null;
    if (reason === 'stopped') {
      setNotice(current.index, current.epoch, {
        kind: 'err',
        title: 'Emparejamiento detenido',
        body: 'La consola se apagó y el emparejamiento se detuvo. La consola está apagada; enciéndela y vuelve a intentarlo.',
        code: 'console_not_running',
      });
    } else if (reason === 'connection-lost') {
      setNotice(current.index, current.epoch, {
        kind: 'err',
        title: 'Se perdió la conexión con el servicio',
        body: 'No se sabe si el emparejamiento terminó. Cuando vuelva el servicio, revisa la lista de dispositivos antes de volver a intentarlo.',
        code: null,
      });
    } else if (reason === 'gone') {
      const exists = (viewState.consoles || []).some((item) => item.index === current.index);
      const code = exists ? 'console_changed' : 'console_not_found';
      const content = pairingErrorMessage({ code });
      if (exists) {
        setNotice(current.index, epochOf(current.index), {
          kind: 'err',
          title: content.title,
          body: content.body,
          code,
        });
      }
      announce(`${content.title}: ${content.body}`);
    }
  }

  /** @param {string} id */
  function selectPairingRequest(id) {
    const current = pairing;
    if (!current) return;
    if (!current.requests.some((request) => request.id === id)) return;
    const clearError =
      current.error?.code === 'pairing_request_not_found' ||
      current.error?.code === 'multiple_pairing_requests';
    pairing = {
      ...current,
      selectedId: id,
      error: clearError ? null : current.error,
    };
  }

  /** @param {number} token */
  function canPollToken(token) {
    if (!alive || !pairing || pairing.token !== token) return false;
    if (!active || !pageVisible) return false;
    if (viewState.connection !== 'ready' || viewState.ready !== true) return false;
    const item = (viewState.consoles || []).find((entry) => entry.index === pairing.index);
    if (!item || !item.running) return false;
    if (epochOf(pairing.index) !== pairing.epoch) return false;
    return true;
  }

  /** @param {number} token */
  function scheduleNextPoll(token) {
    clearPollTimer();
    if (!canPollToken(token)) return;
    pollTimer = setTimeout(() => {
      pollTimer = null;
      void runPoll(token);
    }, PAIRING_POLL_MS);
  }

  /** @param {number} token */
  async function runPoll(token) {
    if (!canPollToken(token)) return;
    if (pollInFlight === token) return;
    pollInFlight = token;
    try {
      const entry = pairing;
      if (!entry || entry.token !== token) return;
      const index = entry.index;
      const epoch = entry.epoch;
      const result = await bridge.request({ op: 'pairing_requests', console: index });
      if (!alive || !pairing || pairing.token !== token || epochOf(index) !== epoch) return;
      const normalized = normalizePairingRequests(result);
      applyPolledRequests(token, normalized.requests, normalized.unreadable);
    } catch (err) {
      if (!alive || !pairing || pairing.token !== token) return;
      const item = (viewState.consoles || []).find((entry) => entry.index === pairing.index);
      if (!item || epochOf(pairing.index) !== pairing.epoch) return;
      const error = normalizeError(err);
      if (error.code === 'console_not_running' || error.code === 'console_not_found') {
        closePairing(error.code === 'console_not_running' ? 'stopped' : 'gone');
        return;
      }
      if (error.code === 'timeout') {
        const timeouts = (pairing.pollTimeouts ?? 0) + 1;
        if (timeouts >= 3) {
          pairing = {
            ...pairing,
            pollTimeouts: timeouts,
            pollError: true,
            error: { code: 'poll_timeout', message: 'request timed out' },
          };
        } else {
          pairing = { ...pairing, pollTimeouts: timeouts };
        }
        return;
      }
      if (
        error.code === 'daemon_stopped' ||
        error.code === 'transport' ||
        error.code === 'malformed' ||
        error.code === 'host_unavailable'
      ) {
        closePairing('connection-lost');
        return;
      }
      pairing = { ...pairing, error, pollError: true };
    } finally {
      if (pollInFlight === token) pollInFlight = 0;
      if (alive && pairing && pairing.token === token && canPollToken(token)) {
        scheduleNextPoll(token);
      }
    }
  }

  /** @param {number} token @param {any[]} requests @param {number} unreadable */
  function applyPolledRequests(token, requests, unreadable = 0) {
    const entry = pairing;
    if (!entry || entry.token !== token) return;
    if (entry.submitting) {
      pairing = {
        ...entry,
        requests,
        unreadableRequests: unreadable,
        error: entry.pollError ? null : entry.error,
        pollTimeouts: 0,
        pollError: false,
      };
      return;
    }
    const previousIds = new Set((entry.requests || []).map((request) => request.id));
    const hasNewRequest = requests.some((request) => !previousIds.has(request.id));
    let selectedId =
      entry.selectedId && requests.some((request) => request.id === entry.selectedId)
        ? entry.selectedId
        : null;
    let error = entry.pollError ? null : entry.error;
    if (hasNewRequest && error) error = null;
    if (entry.selectedId && !selectedId) {
      const keepWrongPin = entry.error?.code === 'pin_rejected' && !hasNewRequest;
      if (!keepWrongPin && !hasNewRequest) {
        error = {
          code: 'pairing_request_not_found',
          message: 'pairing request expired or cancelled',
        };
      }
    }
    if (!selectedId && requests.length === 1) {
      selectedId = requests[0].id;
    }
    pairing = {
      ...entry,
      requests,
      unreadableRequests: unreadable,
      selectedId,
      error,
      pollTimeouts: 0,
      pollError: false,
    };
  }

  $effect(() => {
    const key = pollKey;
    clearPollTimer();
    if (!key) return;
    const token = Number(key.split(':')[0]);
    void Promise.resolve().then(() => {
      if (!alive) return;
      void runPoll(token);
    });
  });

  $effect(() => {
    const connection = viewState.connection;
    const ready = connection === 'ready' && viewState.ready === true;
    if (ready) return;
    const current = pairing;
    if (!current) return;
    const rebuilding = connection === 'rebuilding' || connection === 'ready';
    if (rebuilding && !current.submitting) return;
    closePairing('connection-lost');
    endDeviceAttempt(current.index, current.epoch);
    invalidateDevices(current.index, current.epoch);
    if (store) {
      store.invalidate('consoles');
      store.invalidate('profiles');
    }
  });

  $effect(() => {
    const entry = pairing;
    if (!entry) return;
    const item = (viewState.consoles || []).find((console) => console.index === entry.index);
    if (!item || epochOf(entry.index) !== entry.epoch) {
      closePairing('gone');
      return;
    }
    const running = runningOf(item, entry.index, entry.epoch);
    if (running && !entry.startedRunning) {
      pairing = { ...entry, startedRunning: true };
    } else if (entry.startedRunning && !running) {
      closePairing('stopped');
      return;
    }
    const dev = visibleDeviceEntry(entry.index, entry.epoch);
    if (!entry.submitting && dev && dev.status === 'known' && dev.devices.length > 0) {
      const failed = entry.error;
      clearPollTimer();
      pairing = null;
      if (failed) {
        const content = pairingErrorMessage(failed, failed.outcome ?? null);
        setNotice(entry.index, entry.epoch, {
          kind: 'err',
          title: content.title,
          body: content.body,
          code: content.code,
        });
        announce(`${content.title}: ${content.body}`);
      }
    }
  });

  /** @param {any} outcome @param {string} fallbackName @param {string} consoleName @returns {{ kind: 'ok' | 'info' | 'err', title: string, body: string, code: string | null, pairingSuccess: boolean }} */
  function pairedSuccessContent(outcome, fallbackName, consoleName) {
    const name = outcome.paired?.name || fallbackName || 'El dispositivo';
    const remainingNames = (outcome.remaining || [])
      .map((device) => device.name || device.uuid || 'Dispositivo')
      .join(', ');
    const unverifiedNames = (outcome.unverified || [])
      .map((device) => device.name || device.uuid || 'Dispositivo')
      .join(', ');
    let body = 'Ya puede conectarse. La consola está lista para usarse.';
    /** @type {'ok' | 'info' | 'err'} */
    let kind = 'ok';
    if (remainingNames && unverifiedNames) {
      kind = 'info';
      body = `Ya puede conectarse. Quedan dispositivos anteriores emparejados: ${remainingNames}; y no se pudo confirmar si se quitaron: ${unverifiedNames}. Revisa la lista de dispositivos.`;
    } else if (remainingNames) {
      kind = 'info';
      body = `Ya puede conectarse. Quedan dispositivos anteriores emparejados en esta consola: ${remainingNames}; desempárealos si quieres que no se conecten.`;
    } else if (unverifiedNames) {
      kind = 'info';
      body = `Ya puede conectarse. No se pudo confirmar si se quitaron estos dispositivos anteriores: ${unverifiedNames}. Revisa la lista de dispositivos de la consola.`;
    }
    return {
      kind,
      title: `${name} se emparejó con ${consoleName}`,
      body,
      code: null,
      pairingSuccess: true,
    };
  }

  /** @param {string} pin */
  async function submitPin(pin) {
    if (!alive || !pairing) return;
    const current = pairing;
    if (current.submitting) return;
    const { index, epoch, token } = current;
    /** @param {string} code */
    const failAndClose = (code) => {
      const error = { code, message: code };
      const content = pairingErrorMessage(error);
      clearPollTimer();
      if (pairing && pairing.token === token) pairing = null;
      if ((viewState.consoles || []).some((entry) => entry.index === index)) {
        setNotice(index, epochOf(index), {
          kind: 'err',
          title: content.title,
          body: content.body,
          code,
        });
      }
      announce(`${content.title}: ${content.body}`);
    };
    /** @param {{ code: string, message: string }} error */
    const failInPanel = (error) => {
      if (pairing && pairing.token === token) {
        pairing = { ...pairing, submitting: false, error };
      }
      const content = pairingErrorMessage(error);
      announce(`${content.title}: ${content.body}`);
    };
    if (!sameInstance(index, epoch)) {
      failAndClose('console_changed');
      return;
    }
    const item = (viewState.consoles || []).find((entry) => entry.index === index);
    if (!item) {
      failAndClose('console_not_found');
      return;
    }
    if (!item.running) {
      failAndClose('console_not_running');
      return;
    }
    const dev = visibleDeviceEntry(index, epoch);
    if (!dev || dev.status !== 'known') {
      failInPanel({ code: 'devices_unknown', message: 'device list is not known' });
      return;
    }
    if (dev.devices.length > 0) {
      failAndClose('console_has_device');
      return;
    }
    const selected = current.requests.find((request) => request.id === current.selectedId);
    if (!selected) {
      failInPanel({
        code: 'pairing_request_not_found',
        message: 'pairing request expired or cancelled',
      });
      if (canPollToken(token)) void runPoll(token);
      return;
    }
    pairing = { ...current, submitting: true, error: null };
    announce(`Emparejando ${selected.name} con ${item.name}…`);
    /** @type {{ op: string, console: number, pin: string, name?: string, request: string }} */
    const operation = {
      op: 'pairing_pin',
      console: index,
      pin,
      request: selected.id,
    };
    if (selected.name) operation.name = selected.name;
    beginDeviceAttempt(index, epoch);
    try {
      let result;
      let rawError = null;
      try {
        result = await bridge.request(operation);
      } catch (err) {
        rawError = err;
      }
      if (!alive) return;
      if (!sameInstance(index, epoch)) return;
      const handlingPair = Boolean(pairing && pairing.token === token && pairing.epoch === epoch);
      if (rawError !== null) {
        const error = normalizeError(rawError);
        const outcome = parsePairingOutcome(rawError);
        const content = pairingErrorMessage(error, outcome);
        const outcomePaired = outcome.confirmed === true && outcome.paired;
        if (outcomePaired) markSetupComplete(index, epoch);
        const terminal = error.code === 'console_not_running' || error.code === 'console_not_found';
        if (error.code === 'console_has_device') {
          clearPollTimer();
          pairing = null;
          setNotice(index, epoch, {
            kind: 'err',
            title: content.title,
            body: content.body,
            code: error.code,
          });
          announce(`${content.title}: ${content.body}`);
        } else if (terminal) {
          clearPollTimer();
          if (handlingPair) pairing = null;
          setNotice(index, epoch, {
            kind: 'err',
            title: content.title,
            body: content.body,
            code: error.code,
          });
          announce(`${content.title}: ${content.body}`);
        } else if (outcomePaired) {
          clearPollTimer();
          if (handlingPair) pairing = null;
          setNotice(index, epoch, {
            kind: 'err',
            title: content.title,
            body: content.body,
            code: error.code,
          });
          announce(`${content.title}: ${content.body}`);
        } else {
          const storedError = outcome.hasOutcome ? { ...error, outcome } : error;
          if (handlingPair) {
            pairing = { ...pairing, submitting: false, error: storedError };
          } else {
            setNotice(index, epoch, {
              kind: 'err',
              title: content.title,
              body: content.body,
              code: error.code,
            });
          }
          announce(`${content.title}: ${content.body}`);
          if (
            error.code === 'pairing_request_not_found' ||
            error.code === 'no_pairing_request' ||
            error.code === 'multiple_pairing_requests'
          ) {
            if (canPollToken(token)) void runPoll(token);
          }
        }
        return;
      }
      const outcome = parsePairingOutcome(result);
      if (outcome.confirmed === true && outcome.paired) markSetupComplete(index, epoch);
      if (outcome.confirmed === false || !outcome.paired) {
        const error = {
          code: 'pairing_not_confirmed',
          message: 'pairing was not confirmed',
          outcome,
        };
        const content = pairingErrorMessage(error, outcome);
        if (handlingPair) {
          pairing = { ...pairing, submitting: false, error };
        } else {
          setNotice(index, epoch, {
            kind: 'err',
            title: content.title,
            body: content.body,
            code: error.code,
          });
        }
        announce(`${content.title}: ${content.body}`);
        return;
      }
      const content = pairedSuccessContent(outcome, selected.name, item.name);
      clearPollTimer();
      if (handlingPair) pairing = null;
      setNotice(index, epoch, content);
      announce(`${content.title}. ${content.body}`);
    } finally {
      endDeviceAttempt(index, epoch);
    }
  }

  /** @param {HTMLButtonElement | null} button */
  function startForPair(button) {
    if (!pairing) return;
    const index = pairing.index;
    const epoch = pairing.epoch;
    if (!sameInstance(index, epoch)) return;
    const item = (viewState.consoles || []).find((entry) => entry.index === index);
    if (!item || item.running) return;
    void executePower(item, 'start', button, {});
  }

  /** @param {number} index */
  function retryDevices(index) {
    void loadDevices(index, { force: true });
  }
</script>

<div class="page">
  <div class="page-head">
    <div>
      <div class="kicker">Consolas</div>
      <h1>Enciende, apaga y empareja</h1>
      <p class="lede">
        Una consola es para cualquier dispositivo con Moonlight: TV, teléfono o tableta. Aquí ves
        cuáles están encendidas, quién está jugando y qué dispositivo puede conectarse.
      </p>
    </div>
    {#if !createOpen && viewState.consoles.length > 0}
      <button
        type="button"
        class="btn primary"
        data-create-console
        onclick={() => (createOpen = true)}
      >
        + Nueva consola
      </button>
    {/if}
  </div>

  {#if createdPending}
    <div class="notice err card-notice" role="alert">
      <div>
        <div class="n-title">
          La consola {createdPending.name || createdPending.index} se creó en el puerto
          {createdPending.port}, pero no se pudo actualizar la lista
        </div>
        <div class="n-body">
          La consola existe en el servicio. Actualiza la lista para verla y abrir su firewall.
        </div>
        {#if viewState.connection !== 'ready' || viewState.ready !== true}
          <div class="detail-line" data-created-offline>
            Sin conexión con el servicio: la lista se actualizará cuando vuelva la conexión.
          </div>
        {/if}
        <div class="btn-row firewall-actions">
          <button
            type="button"
            class="btn small"
            disabled={viewState.connection !== 'ready' || viewState.ready !== true}
            onclick={() => retryCreatedList()}
          >
            Actualizar lista
          </button>
        </div>
      </div>
    </div>
  {/if}

  {#if viewState.rebuild_error || errors.length > 0 || discoveryGlobal}
    <div class="stack-notices">
      {#if viewState.rebuild_error}
        <div class="notice err" role="alert">
          <div>
            <div class="n-title">Aviso del servicio</div>
            <div class="n-body">{viewState.rebuild_error}</div>
          </div>
        </div>
      {/if}
      {#each errors as item (item.key)}
        <div class="notice err" role="alert">
          <div>
            <div class="n-title">{item.title}</div>
            <div class="n-body">{item.error.message}</div>
            <div class="detail-line">Código: {item.error.code}</div>
          </div>
        </div>
      {/each}
      {#if discoveryGlobal}
        <div
          class={`notice${discoveryGlobal.kind === 'err' ? ' err' : ''}`}
          role={discoveryGlobal.kind === 'err' ? 'alert' : 'status'}
        >
          <div>
            <div class="n-title">{discoveryGlobal.title}</div>
            <div class="n-body">{discoveryGlobal.body}</div>
          </div>
        </div>
      {/if}
    </div>
  {/if}

  {#if createOpen}
    <CreateConsoleForm
      onCreate={createConsole}
      onCancel={() => (createOpen = false)}
      onRefresh={refreshUnknownCreate}
      outcomePending={createOutcomePending}
      canRefresh={canRefreshUnknownCreate}
    />
  {/if}

  {#if viewState.consoles.length === 0}
    <div class="empty-card">
      <div class="kicker">Sin consolas</div>
      <h2>Todavía no hay consolas</h2>
      <p>
        Una consola es para cualquier dispositivo con Moonlight: TV, teléfono o tableta. Desde aquí
        la creas, la enciendes y apagas, y emparejas un solo dispositivo escribiendo el PIN de
        Moonlight.
      </p>
      {#if !createOpen}
        <div class="btn-row empty-actions">
          <button
            type="button"
            class="btn primary"
            data-create-console
            onclick={() => (createOpen = true)}
          >
            Crear mi primera consola
          </button>
        </div>
      {/if}
    </div>
  {:else}
    <div class="cards">
      {#each consoleRows as row (row.item.index)}
        <ConsoleCard
          item={row.item}
          entry={row.entry}
          session={row.session}
          profile={row.profile}
          game={row.game}
          badge={row.badge}
          transition={row.transition}
          red={row.red}
          profiles={viewState.profiles}
          devices={row.devices}
          pairingOpen={row.pairingOpen}
          pairingState={row.pairingState}
          pairingLocked={row.pairingLocked}
          firewall={row.firewall}
          notice={row.notice}
          hostName={row.hostName}
          starting={row.starting}
          unpairEntry={row.unpairEntry}
          restartRequired={row.restartRequired}
          imageOutdated={row.imageOutdated}
          onPower={onPower}
          onRestart={(item, button) => requestRestart(item, button)}
          onFirewallOpen={(button) => toggleFirewallOpen(row.item.index, button)}
          onFirewallSkip={() => skipFirewallNow(row.item.index)}
          onOpenPair={() => openPairing(row.item)}
          onUnpair={(device, button) => requestUnpair(row.item.index, device, button)}
          onUnpairAll={(button) => requestUnpairAll(row.item.index, row.devices?.status === 'known' ? row.devices.devices : [], button)}
          onRetryDevices={() => retryDevices(row.item.index)}
          onDismissUnpair={() => dismissUnpairError(row.item.index)}
          onSelectRequest={selectPairingRequest}
          onSubmitPin={submitPin}
          onClosePair={() => closePairing('manual')}
          onStartForPair={startForPair}
          onDismissNotice={() => clearNotice(row.item.index)}
        />
      {/each}
    </div>
  {/if}
</div>
