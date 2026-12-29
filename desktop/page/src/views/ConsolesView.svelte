<script>
  import { onMount, tick } from 'svelte';
  import ConsoleCard from '../components/ConsoleCard.svelte';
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

  let {
    viewState,
    bridge,
    store = null,
    openConfirm = () => {},
    announce = () => {},
    dialogOpen = false,
  } = $props();

  /**
   * @typedef {{ code: string, message: string, status?: number }} ErrorShape
   * @typedef {{ busy: 'start' | 'stop' | null, lastAction: 'start' | 'stop' | null, error: ErrorShape | null, warnings: string[] }} Feedback
   */

  let feedback = $state(/** @type {Record<string, Feedback>} */ ({}));
  let alive = false;

  const discoveryGlobal = $derived(discoveryGlobalWarning(viewState));
  const errors = $derived(resourceErrors(viewState));

  const consoleRows = $derived.by(() =>
    viewState.consoles.map((item) => {
      const entry = feedbackFor(item.index);
      return {
        item,
        entry,
        session: sessionOf(item),
        profile: profileDisplay(item, viewState.profiles),
        game: gameOf(item),
        badge: consoleBadge(item, entry),
        transition: isTransitional(item),
        red: discoveryFor(viewState, item.index),
      };
    }),
  );

  onMount(() => {
    alive = true;
    return () => {
      alive = false;
    };
  });

  $effect(() => {
    const indexes = new Set(viewState.consoles.map((item) => item.index));
    /** @type {Record<string, Feedback>} */
    const next = {};
    let changed = false;
    for (const [key, value] of Object.entries(feedback)) {
      if (indexes.has(Number(key))) next[key] = value;
      else changed = true;
    }
    if (changed) feedback = next;
  });

  /** @param {number} index @returns {Feedback} */
  function feedbackFor(index) {
    return feedback[index] || { busy: null, lastAction: null, error: null, warnings: [] };
  }

  /** @param {number} index @param {Partial<Feedback>} patch */
  function updateFeedback(index, patch) {
    if (!alive) return;
    if (!viewState.consoles.some((item) => item.index === index)) return;
    const base = feedback[index] || { busy: null, lastAction: null, error: null, warnings: [] };
    feedback = { ...feedback, [index]: { ...base, ...patch } };
  }

  /** @param {any} item @param {HTMLButtonElement | null} button */
  function onPower(item, button) {
    if (dialogOpen) return;
    const entry = feedbackFor(item.index);
    if (entry.busy || isTransitional(item)) return;
    if (item.running) {
      if (hasOpenSession(item)) {
        requestStopConfirmation(item, button);
        return;
      }
      void executePower(item, 'stop', button);
      return;
    }
    void executePower(item, 'start', button);
  }

  /** @param {any} item @param {HTMLButtonElement | null} button */
  function requestStopConfirmation(item, button) {
    const index = item.index;
    const trigger = button && button.isConnected ? button : null;
    openConfirm({
      kicker: 'Apagar consola',
      confirmLabel: 'Sí, apagar',
      cancelLabel: 'Cancelar',
      danger: true,
      title: (state) => confirmTitle(state, index),
      body: (state) => confirmMessage(state, index),
      valid: (state) => canConfirmStop(state, index),
      onConfirm: () => acceptStop(index),
      onCancel: () => void restoreDialogFocus(trigger),
    });
  }

  /** @param {number} index */
  function acceptStop(index) {
    const item = viewState.consoles.find((entry) => entry.index === index);
    if (!item || !item.running || !hasOpenSession(item)) return;
    void executePower(item, 'stop', null);
  }

  /** @param {HTMLButtonElement | null} trigger */
  async function restoreDialogFocus(trigger) {
    await tick();
    if (!alive || dialogOpen) return;
    if (trigger && trigger.isConnected && !trigger.disabled) trigger.focus();
  }

  /** @param {any} item @param {'start' | 'stop'} action @param {HTMLButtonElement | null} button */
  async function executePower(item, action, button) {
    const index = item.index;
    if (feedbackFor(index).busy) return;
    const hadFocus = Boolean(button && document.activeElement === button);
    updateFeedback(index, { busy: action, lastAction: action, error: null, warnings: [] });
    announce(action === 'start' ? `Encendiendo ${item.name}…` : `Apagando ${item.name}…`);
    try {
      const result = await bridge.request({
        op: action === 'start' ? 'start_console' : 'stop_console',
        console: index,
      });
      if (!alive) return;
      const current = viewState.consoles.find((entry) => entry.index === index);
      if (!current) return;
      const shaped =
        result && typeof result === 'object' ? /** @type {Record<string, unknown>} */ (result) : {};
      const warnings =
        action === 'start' && Array.isArray(shaped.warnings)
          ? shaped.warnings.filter((warning) => typeof warning === 'string' && warning.length > 0)
          : [];
      updateFeedback(index, { busy: null, error: null, warnings });
      announce(action === 'start' ? `${current.name} encendida` : `${current.name} apagada`);
      if (store && viewState.connection === 'ready') void store.refresh('consoles');
      await restoreActionFocus(button, hadFocus);
    } catch (err) {
      if (!alive) return;
      const current = viewState.consoles.find((entry) => entry.index === index);
      if (!current) return;
      const error = normalizeError(err);
      updateFeedback(index, { busy: null, error, warnings: [] });
      announce(
        error.code === 'timeout'
          ? `${action === 'start' ? 'Tiempo de espera agotado al encender' : 'Tiempo de espera agotado al apagar'} ${current.name}`
          : `${action === 'start' ? 'No se pudo encender' : 'No se pudo apagar'} ${current.name}: ${error.message}`,
      );
      if (store && viewState.connection === 'ready') void store.refresh('consoles');
      await restoreActionFocus(button, hadFocus);
    }
  }

  /** @param {HTMLButtonElement | null} button @param {boolean} hadFocus */
  async function restoreActionFocus(button, hadFocus) {
    if (!hadFocus) return;
    await tick();
    if (!alive) return;
    if (
      !shouldRestoreFocus({
        hadFocus,
        dialogOpen,
        button,
        activeElement: document.activeElement,
      })
    ) {
      return;
    }
    button?.focus();
  }
</script>

<div class="page">
  <div class="page-head">
    <div>
      <div class="kicker">Consolas</div>
      <h1>Enciende y apaga tus consolas</h1>
      <p class="lede">
        Una consola es para cualquier dispositivo con Moonlight: TV, teléfono o tableta. Aquí ves
        cuáles están encendidas, quién está jugando y qué juego está abierto.
      </p>
    </div>
  </div>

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

  {#if viewState.consoles.length === 0}
    <div class="empty-card">
      <div class="kicker">Sin consolas</div>
      <h2>Todavía no hay consolas</h2>
      <p>
        Una consola es para cualquier dispositivo con Moonlight: TV, teléfono o tableta. Cuando
        haya una configurada, podrás encenderla, apagarla y ver quién está jugando aquí.
      </p>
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
          onPower={onPower}
        />
      {/each}
    </div>
  {/if}
</div>
