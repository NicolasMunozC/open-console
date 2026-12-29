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
    resourceErrors,
    sessionOf,
  } from '../lib/consoleText.js';
  import { normalizeError } from '../lib/errors.js';
  import { shouldRestoreFocus } from '../lib/focus.js';
  import { PAIRING_POLL_MS, normalizeDevices, normalizePairingRequests, pairingErrorMessage, unpairErrorMessage } from '../lib/pairing.js';
  import { createConsoleError, parseCreatedConsole, parsePaired } from '../lib/consoleAdmin.js';

  let {
    viewState,
    bridge,
    store = null,
    openConfirm = () => {},
    announce = () => {},
    dialogOpen = false,
    active = true,
  } = $props();

  /**
   * @typedef {{ code: string, message: string, status?: number }} ErrorShape
   * @typedef {{ epoch: number, token: number, busy: 'start' | 'stop' | null, lastAction: 'start' | 'stop' | null, error: ErrorShape | null, warnings: string[], syncing: boolean, confirmedRunning: boolean | null }} Feedback
   * @typedef {{ epoch: number, loading: boolean, loaded: boolean, devices: any[], error: ErrorShape | null, dirty: boolean }} DevicesEntry
   * @typedef {{ epoch: number, token: number, status: 'pending' | 'opening' | 'open' | 'needs', error: ErrorShape | null }} FirewallEntry
   * @typedef {{ epoch: number, notice: { kind: 'ok' | 'err' | 'info', title: string, body: string, code?: string | null } }} NoticeEntry
   * @typedef {{ epoch: number, token: number, busyUuid: string | null, error: ErrorShape | null }} UnpairEntry
   * @typedef {{ index: number, epoch: number, token: number, requests: any[], selectedId: string | null, submitting: boolean, error: ErrorShape | null, startedRunning: boolean }} PairingEntry
   * @typedef {{ index: number, name: string, port: number, token: number }} CreatedPending
   */

  let feedback = $state(/** @type {Record<string, Feedback>} */ ({}));
  let devices = $state(/** @type {Record<string, DevicesEntry>} */ ({}));
  let firewalls = $state(/** @type {Record<string, FirewallEntry>} */ ({}));
  let notices = $state(/** @type {Record<string, NoticeEntry>} */ ({}));
  let unpairs = $state(/** @type {Record<string, UnpairEntry>} */ ({}));
  let pairing = $state(/** @type {PairingEntry | null} */ (null));
  let createOpen = $state(false);
  let createdPending = $state(/** @type {CreatedPending | null} */ (null));
  let pageVisible = $state(true);
  let instanceTick = $state(0);
  let alive = false;

  /** @type {Map<number, number>} */
  const epochs = new Map();
  /** @type {Map<number, string>} */
  const identities = new Map();
  /** @type {Map<number, number>} */
  const deviceTokens = new Map();
  /** @type {Map<number, boolean>} */
  const knownRunning = new Map();
  let actionSeq = 0;
  let deviceSeq = 0;
  let firewallSeq = 0;
  let pairingSeq = 0;
  let unpairSeq = 0;
  let createSeq = 0;
  let createInFlight = false;
  /** @type {ReturnType<typeof setTimeout> | null} */
  let pollTimer = null;
  let pollInFlight = 0;

  const discoveryGlobal = $derived(discoveryGlobalWarning(viewState));
  const errors = $derived(resourceErrors(viewState));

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
        devices: entryFor(devices, rawItem.index, epoch),
        firewall: entryFor(firewalls, rawItem.index, epoch),
        notice: entryFor(notices, rawItem.index, epoch)?.notice ?? null,
        pairingOpen,
        pairingState: pairingOpen ? pairing : null,
        hostName,
        starting: entry.busy === 'start',
        unpairEntry: unpairFor(rawItem.index),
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
    return () => {
      alive = false;
      document.removeEventListener('visibilitychange', onVisibility);
      clearPollTimer();
    };
  });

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
        changed = true;
      }
    }
    for (const index of [...identities.keys()]) {
      if (!seen.has(index)) {
        identities.delete(index);
        epochs.set(index, (epochs.get(index) || 0) + 1);
        changed = true;
      }
    }
    if (changed) instanceTick += 1;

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
    const prunedFirewalls = pruneByEpoch(firewalls, seen);
    if (prunedFirewalls.changed) firewalls = prunedFirewalls.next;
    const prunedNotices = pruneByEpoch(notices, seen);
    if (prunedNotices.changed) notices = prunedNotices.next;
    const prunedUnpairs = pruneByEpoch(unpairs, seen);
    if (prunedUnpairs.changed) unpairs = prunedUnpairs.next;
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
  function markDevicesDirty(index) {
    const epoch = epochOf(index);
    if (!sameInstance(index, epoch)) return;
    const existing = entryFor(devices, index, epoch);
    devices = {
      ...devices,
      [index]: {
        epoch,
        loading: false,
        loaded: existing?.loaded ?? false,
        devices: existing?.devices ?? [],
        error: null,
        dirty: true,
      },
    };
  }

  /**
   * @param {number} index
   * @param {{ force?: boolean }} [options]
   * @returns {Promise<void>}
   */
  async function loadDevices(index, options = {}) {
    if (!alive) return;
    const epoch = epochOf(index);
    const item = (viewState.consoles || []).find((entry) => entry.index === index);
    if (!item || !item.running) return;
    if (viewState.connection !== 'ready' || viewState.ready !== true) return;
    const existing = entryFor(devices, index, epoch);
    if (
      !options.force &&
      existing &&
      (existing.loading || existing.error || (existing.loaded && !existing.dirty))
    ) {
      return;
    }
    const token = ++deviceSeq;
    deviceTokens.set(index, token);
    const base = existing || {
      epoch,
      loading: false,
      loaded: false,
      devices: [],
      error: null,
      dirty: false,
    };
    devices = {
      ...devices,
      [index]: {
        ...base,
        epoch,
        loading: true,
        error: options.force ? null : base.error,
        dirty: false,
      },
    };
    try {
      const result = await bridge.request({ op: 'devices', console: index });
      if (!alive || epochOf(index) !== epoch || deviceTokens.get(index) !== token) return;
      devices = {
        ...devices,
        [index]: {
          epoch,
          loading: false,
          loaded: true,
          devices: normalizeDevices(result),
          error: null,
          dirty: false,
        },
      };
    } catch (err) {
      if (!alive || epochOf(index) !== epoch || deviceTokens.get(index) !== token) return;
      const error = normalizeError(err);
      if (error.code === 'console_not_running') {
        devices = {
          ...devices,
          [index]: {
            epoch,
            loading: false,
            loaded: false,
            devices: [],
            error: null,
            dirty: false,
          },
        };
        return;
      }
      devices = {
        ...devices,
        [index]: {
          ...base,
          epoch,
          loading: false,
          dirty: false,
          error,
        },
      };
    }
  }

  $effect(() => {
    const ready = viewState.connection === 'ready' && viewState.ready === true;
    if (!ready) return;
    const revision = instanceTick;
    void revision;
    for (const item of viewState.consoles || []) {
      const index = item.index;
      const wasRunning = knownRunning.get(index) === true;
      if (!item.running) {
        knownRunning.set(index, false);
        continue;
      }
      knownRunning.set(index, true);
      const epoch = epochOf(index);
      const existing = entryFor(devices, index, epoch);
      if (!wasRunning && existing && existing.loaded && !existing.loading) {
        markDevicesDirty(index);
        continue;
      }
      if (
        !existing ||
        existing.dirty ||
        (!existing.loaded && !existing.loading && !existing.error)
      ) {
        void loadDevices(index);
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
      });
      if (action === 'start') markDevicesDirty(index);
      announce(action === 'start' ? `${current.name} encendida` : `${current.name} apagada`);
      if (store && (viewState.connection === 'ready' || viewState.connection === 'rebuilding')) {
        void store.refreshFresh('status');
        await store.refreshFresh('consoles');
      }
      if (!alive || !sameInstance(index, epoch)) return;
      if (feedbackFor(index).token !== token) return;
      updateFeedback(index, epoch, token, { syncing: false, confirmedRunning: null });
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
        void store.refreshFresh('status');
        void store.refreshFresh('consoles');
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
    createInFlight = true;
    const token = ++createSeq;
    try {
      const result = await bridge.request({
        op: 'add_console',
        name: payload.name ? payload.name : null,
      });
      if (!alive || token !== createSeq) return { ok: true };
      const created = parseCreatedConsole(result);
      if (!created) {
        return {
          ok: false,
          error: {
            field: 'form',
            title: 'No se pudo leer la consola creada',
            body: 'El servicio no devolvió el número o el puerto de la consola. Actualiza la lista antes de volver a intentarlo.',
            code: null,
          },
        };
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
      return { ok: false, error: createConsoleError(normalizeError(err)) };
    } finally {
      createInFlight = false;
    }
  }

  /** @param {{ index: number, name: string, port: number }} created */
  function setupCreatedConsole(created) {
    const index = created.index;
    const epoch = epochOf(index);
    firewalls = {
      ...firewalls,
      [index]: { epoch, status: 'pending', error: null, token: 0 },
    };
    devices = {
      ...devices,
      [index]: {
        epoch,
        loading: false,
        loaded: true,
        devices: [],
        error: null,
        dirty: false,
      },
    };
    clearNotice(index);
  }

  $effect(() => {
    const pending = createdPending;
    if (!pending) return;
    const item = (viewState.consoles || []).find((entry) => entry.index === pending.index);
    if (!item) return;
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
    if (!entry || entry.status === 'opening' || entry.status === 'open') return;
    void openFirewall(index, epoch, button);
  }

  /** @param {number} index @param {number} epoch @param {HTMLButtonElement | null} button */
  async function openFirewall(index, epoch, button) {
    if (!alive || !sameInstance(index, epoch)) return;
    const entry = entryFor(firewalls, index, epoch);
    if (!entry || entry.status === 'opening' || entry.status === 'open') return;
    const token = ++firewallSeq;
    const item = (viewState.consoles || []).find((current) => current.index === index);
    firewalls = {
      ...firewalls,
      [index]: { epoch, status: 'opening', error: null, token },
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
        [index]: { epoch, status: 'open', error: null, token },
      };
      announce(`Firewall abierto para ${item?.name || `consola ${index}`}`);
    } catch (err) {
      if (!alive || !sameInstance(index, epoch)) return;
      const current = entryFor(firewalls, index, epoch);
      if (!current || current.token !== token) return;
      const error = normalizeError(err);
      firewalls = {
        ...firewalls,
        [index]: { epoch, status: 'needs', error, token },
      };
      announce(`No se pudo abrir el firewall de ${item?.name || `consola ${index}`}`);
    }
  }

  /** @param {number} index */
  function skipFirewallNow(index) {
    const epoch = epochOf(index);
    const entry = entryFor(firewalls, index, epoch);
    if (!entry || entry.status !== 'pending') return;
    firewalls = {
      ...firewalls,
      [index]: { epoch, status: 'needs', error: null, token: entry.token },
    };
  }

  // ---- Devices / unpair ----

  /** @param {number} index @param {HTMLButtonElement | null} trigger */
  function requestUnpair(index, device, trigger) {
    if (dialogOpen) return;
    const epoch = epochOf(index);
    const item = (viewState.consoles || []).find((entry) => entry.index === index);
    if (!item || !device || !device.uuid) return;
    if (unpairFor(index).busyUuid) return;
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
      valid: (state) => {
        if (!(state.consoles || []).some((entry) => entry.index === index)) return false;
        if (epochOf(index) !== epoch) return false;
        if (unpairFor(index).busyUuid) return false;
        const current = entryFor(devices, index, epoch);
        return Boolean(current && current.devices.some((entry) => entry.uuid === uuid));
      },
      onConfirm: () => acceptUnpair(index, epoch, uuid, deviceName, consoleName),
      onCancel: () => void restoreDialogFocus(triggerEl),
    });
  }

  /** @param {number} index @param {any[]} devicesList @param {HTMLButtonElement | null} trigger */
  function requestUnpairAll(index, devicesList, trigger) {
    if (dialogOpen) return;
    const epoch = epochOf(index);
    const item = (viewState.consoles || []).find((entry) => entry.index === index);
    if (!item || !Array.isArray(devicesList) || devicesList.length === 0) return;
    if (unpairFor(index).busyUuid) return;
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
      valid: (state) => {
        if (!(state.consoles || []).some((entry) => entry.index === index)) return false;
        if (epochOf(index) !== epoch) return false;
        if (unpairFor(index).busyUuid) return false;
        const current = entryFor(devices, index, epoch);
        return Boolean(current && current.devices.length > 0);
      },
      onConfirm: () => acceptUnpairAll(index, epoch, names.join(', '), consoleName),
      onCancel: () => void restoreDialogFocus(triggerEl),
    });
  }

  /** @param {number} index @param {number} epoch @param {string} uuid @param {string} deviceName @param {string} consoleName */
  function acceptUnpair(index, epoch, uuid, deviceName, consoleName) {
    if (!sameInstance(index, epoch)) return;
    const item = (viewState.consoles || []).find((entry) => entry.index === index);
    if (!item || !item.running) return;
    if (unpairFor(index).busyUuid) return;
    const current = entryFor(devices, index, epoch);
    if (!current || !current.devices.some((entry) => entry.uuid === uuid)) return;
    void executeUnpair(index, epoch, uuid, deviceName, consoleName);
  }

  /** @param {number} index @param {number} epoch @param {string} uuid @param {string} deviceName @param {string} consoleName */
  async function executeUnpair(index, epoch, uuid, deviceName, consoleName) {
    const token = ++unpairSeq;
    setUnpair(index, epoch, { token, busyUuid: uuid, error: null });
    announce(`Desemparejando ${deviceName} de ${consoleName}…`);
    try {
      await bridge.request({ op: 'unpair_device', console: index, uuid });
      if (!alive || !sameInstance(index, epoch)) return;
      if (unpairFor(index).token !== token) return;
      setUnpair(index, epoch, { busyUuid: null, error: null, token });
      announce(`${deviceName} se desemparejó de ${consoleName}`);
      await loadDevices(index, { force: true });
    } catch (err) {
      if (!alive || !sameInstance(index, epoch)) return;
      if (unpairFor(index).token !== token) return;
      const error = normalizeError(err);
      setUnpair(index, epoch, { busyUuid: null, error, token });
      const content = unpairErrorMessage(error);
      announce(`${content.title}: ${content.body}`);
      if (error.code === 'device_not_found') void loadDevices(index, { force: true });
    }
  }

  /** @param {number} index @param {number} epoch @param {string} names @param {string} consoleName */
  function acceptUnpairAll(index, epoch, names, consoleName) {
    if (!sameInstance(index, epoch)) return;
    const item = (viewState.consoles || []).find((entry) => entry.index === index);
    if (!item || !item.running) return;
    if (unpairFor(index).busyUuid) return;
    const current = entryFor(devices, index, epoch);
    if (!current || current.devices.length === 0) return;
    void executeUnpairAll(index, epoch, names, consoleName);
  }

  /** @param {number} index @param {number} epoch @param {string} names @param {string} consoleName */
  async function executeUnpairAll(index, epoch, names, consoleName) {
    const token = ++unpairSeq;
    setUnpair(index, epoch, { token, busyUuid: '*', error: null });
    announce(`Desemparejando todos los dispositivos de ${consoleName}…`);
    try {
      await bridge.request({ op: 'unpair_all', console: index });
      if (!alive || !sameInstance(index, epoch)) return;
      if (unpairFor(index).token !== token) return;
      setUnpair(index, epoch, { busyUuid: null, error: null, token });
      announce(`${names} se desemparejaron de ${consoleName}`);
      await loadDevices(index, { force: true });
    } catch (err) {
      if (!alive || !sameInstance(index, epoch)) return;
      if (unpairFor(index).token !== token) return;
      const error = normalizeError(err);
      setUnpair(index, epoch, { busyUuid: null, error, token });
      const content = unpairErrorMessage(error);
      announce(`${content.title}: ${content.body}`);
      if (error.code === 'device_not_found') void loadDevices(index, { force: true });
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
    const epoch = epochOf(item.index);
    const token = ++pairingSeq;
    clearPollTimer();
    pairing = {
      index: item.index,
      epoch,
      token,
      requests: [],
      selectedId: null,
      submitting: false,
      error: null,
      startedRunning: item.running === true,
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
        body: 'El emparejamiento se detuvo. Cuando vuelva el servicio, vuelve a intentarlo.',
        code: null,
      });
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
      applyPolledRequests(token, normalizePairingRequests(result));
    } catch (err) {
      if (!alive || !pairing || pairing.token !== token) return;
      const item = (viewState.consoles || []).find((entry) => entry.index === pairing.index);
      if (!item || epochOf(pairing.index) !== pairing.epoch) return;
      const error = normalizeError(err);
      if (error.code === 'console_not_running' || error.code === 'console_not_found') {
        closePairing(error.code === 'console_not_running' ? 'stopped' : 'gone');
        return;
      }
      if (
        error.code === 'daemon_stopped' ||
        error.code === 'transport' ||
        error.code === 'malformed' ||
        error.code === 'host_unavailable' ||
        error.code === 'timeout'
      ) {
        closePairing('connection-lost');
        return;
      }
      pairing = { ...pairing, error };
    } finally {
      if (pollInFlight === token) pollInFlight = 0;
      if (alive && pairing && pairing.token === token && canPollToken(token)) {
        scheduleNextPoll(token);
      }
    }
  }

  /** @param {number} token @param {any[]} requests */
  function applyPolledRequests(token, requests) {
    const entry = pairing;
    if (!entry || entry.token !== token) return;
    if (entry.submitting) {
      pairing = { ...entry, requests };
      return;
    }
    let selectedId =
      entry.selectedId && requests.some((request) => request.id === entry.selectedId)
        ? entry.selectedId
        : null;
    let error = entry.error;
    if (entry.selectedId && !selectedId) {
      error = {
        code: 'pairing_request_not_found',
        message: 'pairing request expired or cancelled',
      };
    }
    if (!selectedId && requests.length === 1) {
      const next = requests[0].id;
      if (!entry.selectedId && error?.code === 'pairing_request_not_found') error = null;
      selectedId = next;
    }
    if (selectedId !== entry.selectedId && error?.code === 'pairing_request_not_found') {
      error = null;
    }
    pairing = { ...entry, requests, selectedId, error };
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
    const ready = viewState.connection === 'ready' && viewState.ready === true;
    if (!ready && pairing) closePairing('connection-lost');
  });

  $effect(() => {
    const entry = pairing;
    if (!entry) return;
    const item = (viewState.consoles || []).find((console) => console.index === entry.index);
    if (!item || epochOf(entry.index) !== entry.epoch) {
      closePairing('gone');
      return;
    }
    if (item.running && !entry.startedRunning) {
      pairing = { ...entry, startedRunning: true };
    } else if (entry.startedRunning && !item.running) {
      closePairing('stopped');
    }
  });

  /** @param {string} pin */
  async function submitPin(pin) {
    if (!alive || !pairing) return;
    const current = pairing;
    if (current.submitting) return;
    const { index, epoch, token } = current;
    if (!sameInstance(index, epoch)) return;
    const item = (viewState.consoles || []).find((entry) => entry.index === index);
    if (!item || !item.running) return;
    const selected = current.requests.find((request) => request.id === current.selectedId);
    if (!selected) return;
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
    let result;
    try {
      result = await bridge.request(operation);
    } catch (err) {
      if (!alive) return;
      if (!pairing || pairing.token !== token || pairing.epoch !== epoch) return;
      if (!sameInstance(index, epoch)) return;
      const error = normalizeError(err);
      if (error.code === 'console_not_running' || error.code === 'console_not_found') {
        closePairing(error.code === 'console_not_running' ? 'stopped' : 'gone');
        return;
      }
      if (error.code === 'console_has_device') {
        clearPollTimer();
        pairing = null;
        setNotice(index, epoch, {
          kind: 'err',
          title: 'La consola ya tiene un dispositivo emparejado',
          body: 'Alguien emparejó un dispositivo mientras tanto. Para usar otro, desempareja el actual o crea una consola nueva.',
          code: error.code,
        });
        announce('La consola ya tiene un dispositivo emparejado');
        void loadDevices(index, { force: true });
        return;
      }
      pairing = { ...pairing, submitting: false, error };
      const content = pairingErrorMessage(error);
      announce(`${content.title}: ${content.body}`);
      if (
        error.code === 'pairing_request_not_found' ||
        error.code === 'no_pairing_request' ||
        error.code === 'multiple_pairing_requests'
      ) {
        if (canPollToken(token)) void runPoll(token);
      }
      return;
    }
    if (!alive) return;
    if (!pairing || pairing.token !== token || pairing.epoch !== epoch) return;
    if (!sameInstance(index, epoch)) return;
    const paired = parsePaired(result);
    const pairedName = paired?.name || selected.name;
    clearPollTimer();
    pairing = null;
    const remaining = paired?.remaining?.length || 0;
    setNotice(index, epoch, {
      kind: 'ok',
      title: `${pairedName} se emparejó con ${item.name}`,
      body:
        remaining > 0
          ? 'Ya puede conectarse. Quedan dispositivos anteriores emparejados en esta consola; desempárealos si quieres que no se conecten.'
          : 'Ya puede conectarse. La consola está lista para usarse.',
      code: null,
    });
    announce(`${pairedName} se emparejó con ${item.name}. La consola está lista.`);
    void loadDevices(index, { force: true });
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
        <div class="btn-row firewall-actions">
          <button type="button" class="btn small" onclick={() => retryCreatedList()}>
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
          firewall={row.firewall}
          notice={row.notice}
          hostName={row.hostName}
          starting={row.starting}
          unpairEntry={row.unpairEntry}
          onPower={onPower}
          onFirewallOpen={(button) => toggleFirewallOpen(row.item.index, button)}
          onFirewallSkip={() => skipFirewallNow(row.item.index)}
          onOpenPair={() => openPairing(row.item)}
          onUnpair={(device, button) => requestUnpair(row.item.index, device, button)}
          onUnpairAll={(button) => requestUnpairAll(row.item.index, row.devices?.devices || [], button)}
          onRetryDevices={() => retryDevices(row.item.index)}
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
