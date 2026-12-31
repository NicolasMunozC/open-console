<script>
  import { onMount, tick } from 'svelte';
  import GameCard from '../components/GameCard.svelte';
  import GameForm from '../components/GameForm.svelte';
  import GameTestPanel from '../components/GameTestPanel.svelte';
  import { normalizeError } from '../lib/errors.js';
  import {
    consoleReason,
    copyIdMap,
    externalAttempt,
    gameFingerprint,
    gameFormError,
    gameName,
    gamesListErrorMessage,
    gameSourceLabel,
    groupLocalGames,
    idMap,
    profileChoices,
    protonLabel,
    removeErrorMessage,
    removalConfirmationValid,
    rescanErrorMessage,
    shouldShowLaunchOptions,
    stateKey,
    testErrorMessage,
  } from '../lib/games.js';

  let {
    viewState,
    bridge,
    store = null,
    openConfirm: openConfirmDialog = () => {},
    announce = () => {},
    dialogOpen = false,
  } = $props();

  let openCardId = $state(/** @type {string | null} */ (null));
  let form = $state(/** @type {any} */ (null));
  let attempts = $state(/** @type {Record<string, any>} */ (idMap()));
  let linkHints = $state(/** @type {Record<string, any>} */ (idMap()));
  let linkNotices = $state(/** @type {Record<string, any>} */ (idMap()));
  let serviceWarnings = $state(/** @type {Record<string, any>} */ (idMap()));
  let linkBusy = $state(/** @type {Record<string, boolean>} */ (idMap()));
  let removeFeedback = $state(/** @type {Record<string, any>} */ (idMap()));
  let removing = $state(/** @type {Record<string, boolean>} */ (idMap()));
  let rescanBusy = $state(false);
  let rescanError = $state(/** @type {any} */ (null));
  let connectionSession = $state(0);
  let alive = false;
  let lastReady = false;
  let attemptSeq = 0;
  let formSeq = 0;
  /** @type {HTMLElement | null} */
  let formOpener = null;
  /** @type {Map<string, any>} */
  const seenExternal = new Map();

  const groups = $derived(groupLocalGames(viewState.games));
  const localList = $derived(
    Array.isArray(viewState.games)
      ? viewState.games.filter((game) => game && game.source === 'local')
      : [],
  );
  const gamesError = $derived(
    viewState.errors?.games ? gamesListErrorMessage(viewState.errors.games) : null,
  );
  const currentFormEntry = $derived.by(() => {
    if (!form || form.mode === 'add') return null;
    return findLocalGame(form.gameId);
  });
  const liveAttempts = $derived.by(() => {
    const map = idMap();
    for (const game of localList) map[game.id] = attemptFor(game);
    return map;
  });
  const formStaleMessage = $derived.by(() => {
    if (!form || form.mode === 'add') return null;
    if (!currentFormEntry) {
      return 'Este juego ya no está en la lista. Cierra el formulario y vuelve a abrir la lista.';
    }
    if (gameFingerprint(currentFormEntry) !== form.fingerprint) {
      return 'Este juego cambió en la lista mientras tenías el formulario abierto. Cierra el formulario y vuelve a abrirlo para no pisar los cambios.';
    }
    return null;
  });

  onMount(() => {
    alive = true;
    return () => {
      alive = false;
    };
  });

  /** @param {any} [state] */
  function localGamesFrom(state = viewState) {
    return Array.isArray(state?.games)
      ? state.games.filter((game) => game && game.source === 'local')
      : [];
  }

  /** @param {string} id @param {any} [state] */
  function findLocalGame(id, state = viewState) {
    return localGamesFrom(state).find((game) => game.id === id) ?? null;
  }

  function unknownLaunchContent() {
    return {
      title: 'No se sabe si la prueba funcionó',
      body: 'Se perdió la conexión o el servicio se reinició antes de recibir la respuesta. No se sabe si la prueba llegó a abrir el juego; no se da por buena. La lista se actualizará cuando vuelva la conexión y tendrás que probarlo de nuevo.',
      detail: null,
      code: null,
      unknown: true,
    };
  }

  function unknownResultContent() {
    return {
      title: 'No se sabe si el resultado se guardó',
      body: 'Se perdió la conexión con el servicio antes de saber si guardó el resultado. El juego puede seguir pendiente o haber quedado listo; no se da por aprobado. La lista se actualizará cuando vuelva la conexión; compruébala antes de volver a probar.',
      detail: null,
      code: null,
      unknown: true,
    };
  }

  /** @param {string} name @param {string | null | undefined} consoleName */
  function consoleStoppedContent(name, consoleName) {
    const where = consoleName ? `La consola ${consoleName} se apagó` : 'La consola se apagó';
    return {
      title: 'No se sabe si la prueba funcionó',
      body: `${where} durante la prueba de ${name}, así que el resultado es desconocido y no se da por buena. Enciéndela y tienes que probarlo de nuevo.`,
      detail: null,
      code: null,
      unknown: true,
    };
  }

  /** @param {string} name @param {string | null | undefined} consoleName */
  function testGoneContent(name, consoleName) {
    const place = consoleName ? ` en ${consoleName}` : '';
    return {
      title: 'No se sabe si la prueba funcionó',
      body: `El servicio ya no informa de la prueba de ${name}${place}, así que el resultado es desconocido y no se da por bueno. Tienes que probarlo de nuevo.`,
      detail: null,
      code: null,
      unknown: true,
    };
  }

  $effect(() => {
    const ready = viewState.connection === 'ready' && viewState.ready === true;
    if (ready !== lastReady) {
      lastReady = ready;
      connectionSession += 1;
    }
  });

  $effect(() => {
    if (!form || form.mode === 'add') return;
    if (!findLocalGame(form.gameId)) form = null;
  });

  $effect(() => {
    const ready = viewState.connection === 'ready' && viewState.ready === true;
    const session = connectionSession;
    const resync = viewState.resyncSeq ?? 0;
    const localListNow = localGamesFrom();
    const ids = new Set(localListNow.map((game) => game.id));
    let changed = false;
    const nextAttempts = copyIdMap(attempts);
    for (const id of Object.keys(nextAttempts)) {
      const attempt = nextAttempts[id];
      if (!ids.has(id)) {
        delete nextAttempts[id];
        changed = true;
        continue;
      }
      const game = findLocalGame(id);
      if (!game || !attempt || attempt.fingerprint !== gameFingerprint(game)) {
        delete nextAttempts[id];
        changed = true;
        continue;
      }
      if (!['starting', 'opened', 'submitting'].includes(attempt.phase)) continue;
      const live =
        ready &&
        attempt.connectionSession === session &&
        (attempt.resyncSeq ?? 0) === resync &&
        game &&
        stateKey(game) === 'pending' &&
        gameFingerprint(game) === attempt.fingerprint;
      if (live) {
        if (Number.isInteger(attempt.consoleIndex)) {
          const consoleEntry = (viewState.consoles || []).find(
            (item) => item && item.index === attempt.consoleIndex,
          );
          if (!consoleEntry || consoleEntry.running !== true) {
            const content = consoleStoppedContent(
              attempt.name || gameName(game),
              attempt.consoleName,
            );
            nextAttempts[id] = {
              ...attempt,
              token: (attempt.token ?? 0) + 1,
              phase: 'unknown',
              content,
            };
            changed = true;
            announce(content.title);
          }
        }
        continue;
      }
      const content = attempt.phase === 'submitting' ? unknownResultContent() : unknownLaunchContent();
      nextAttempts[id] = {
        ...attempt,
        token: (attempt.token ?? 0) + 1,
        phase: 'unknown',
        content,
      };
      changed = true;
      announce(content.title);
      if (store) void store.refresh('games');
    }

    // Remember external attempts seen through the API so that when one
    // disappears (for example because its console was stopped) the person is
    // told the outcome is unknown instead of being offered approval or silence.
    for (const game of localListNow) {
      const ext = externalAttempt(game, viewState.consoles);
      if (ext) {
        seenExternal.set(game.id, {
          consoleIndex: ext.consoleIndex,
          consoleName: ext.consoleName,
          name: gameName(game),
          fingerprint: gameFingerprint(game),
        });
        continue;
      }
      const seen = seenExternal.get(game.id);
      if (!seen) continue;
      seenExternal.delete(game.id);
      const active = nextAttempts[game.id];
      if (active && ['starting', 'opened', 'submitting'].includes(active.phase)) continue;
      if (stateKey(game) !== 'pending') continue;
      const consoleEntry = Number.isInteger(seen.consoleIndex)
        ? (viewState.consoles || []).find((item) => item && item.index === seen.consoleIndex)
        : null;
      const stopped = Number.isInteger(seen.consoleIndex)
        ? !consoleEntry || consoleEntry.running !== true
        : false;
      const content = stopped
        ? consoleStoppedContent(seen.name || gameName(game), seen.consoleName)
        : testGoneContent(seen.name || gameName(game), seen.consoleName);
      nextAttempts[game.id] = {
        phase: 'unknown',
        token: ++attemptSeq,
        gameId: game.id,
        name: seen.name || gameName(game),
        external: true,
        consoleIndex: seen.consoleIndex,
        consoleName: seen.consoleName,
        fingerprint: gameFingerprint(game),
        connectionSession: session,
        resyncSeq: resync,
        content,
      };
      changed = true;
      announce(content.title);
    }
    for (const id of [...seenExternal.keys()]) {
      if (!ids.has(id)) seenExternal.delete(id);
    }
    if (changed) attempts = nextAttempts;

    let mapsChanged = false;
    const nextHints = copyIdMap(linkHints);
    for (const id of Object.keys(nextHints)) {
      if (!ids.has(id)) {
        delete nextHints[id];
        mapsChanged = true;
      }
    }
    if (mapsChanged) linkHints = nextHints;

    let noticesChanged = false;
    const nextNotices = copyIdMap(linkNotices);
    for (const id of Object.keys(nextNotices)) {
      if (!ids.has(id)) {
        delete nextNotices[id];
        noticesChanged = true;
      }
    }
    if (noticesChanged) linkNotices = nextNotices;

    let warningsChanged = false;
    const nextWarnings = copyIdMap(serviceWarnings);
    for (const id of Object.keys(nextWarnings)) {
      if (!ids.has(id)) {
        delete nextWarnings[id];
        warningsChanged = true;
      }
    }
    if (warningsChanged) serviceWarnings = nextWarnings;

    let feedbackChanged = false;
    const nextFeedback = copyIdMap(removeFeedback);
    for (const id of Object.keys(nextFeedback)) {
      if (!ids.has(id)) {
        delete nextFeedback[id];
        feedbackChanged = true;
      }
    }
    if (feedbackChanged) removeFeedback = nextFeedback;
  });

  async function rescanGames() {
    if (rescanBusy) return;
    rescanBusy = true;
    rescanError = null;
    announce('Buscando juegos en el PC…');
    try {
      await bridge.request({ op: 'rescan_games' });
      if (!alive) return;
      rescanError = null;
      await refreshGamesFresh();
      if (!alive) return;
      announce('Búsqueda de juegos terminada');
    } catch (err) {
      if (!alive) return;
      rescanError = rescanErrorMessage(normalizeError(err));
      announce(`${rescanError.title}: ${rescanError.code}`);
    } finally {
      rescanBusy = false;
    }
  }

  function retryGames() {
    if (store) void store.refresh('games');
  }

  async function refreshGamesFresh() {
    if (!store) return;
    try {
      await store.refreshFresh('games');
    } catch {
      // The store shows its own refresh error; the write already succeeded.
    }
  }

  /** @param {string} id */
  function toggleCard(id) {
    if (openCardId === id) {
      openCardId = null;
      if (form && form.mode !== 'add' && form.gameId === id && !form.submitting) form = null;
    } else {
      openCardId = id;
    }
  }

  /** @param {HTMLElement | null | undefined} trigger */
  function rememberOpener(trigger) {
    formOpener = trigger instanceof HTMLElement ? trigger : null;
  }

  /** @param {HTMLElement | null} opener @param {string | null} gameId */
  async function restoreFormFocus(opener, gameId) {
    await tick();
    if (!alive || dialogOpen) return;
    const active = document.activeElement;
    const lost =
      active === null ||
      active === document.body ||
      active === document.documentElement ||
      (active instanceof HTMLElement && !active.isConnected);
    if (!lost) return;
    let target =
      opener && opener.isConnected && !(opener instanceof HTMLButtonElement && opener.disabled)
        ? opener
        : null;
    if (!target && gameId) {
      const cards = [...document.querySelectorAll('[data-game-id]')];
      const card = cards.find((element) => element.getAttribute('data-game-id') === gameId);
      if (card instanceof HTMLElement) target = card;
    }
    if (target) target.focus();
  }

  /** @param {any} game @param {HTMLElement | null} [trigger] */
  function openConfirm(game, trigger = null) {
    if (!game || form?.submitting) return;
    const showOptions = shouldShowLaunchOptions(game);
    const usesDefaultProton = game.proton_default === true;
    rememberOpener(trigger);
    form = {
      key: `confirm:${game.id}:${++formSeq}`,
      mode: 'confirm',
      gameId: game.id,
      detectedId: game.detected === true ? game.id : null,
      fingerprint: gameFingerprint(game),
      initial: {
        id: game.id,
        name: game.name || '',
        dir: game.dir || '',
        exe: game.exe || '',
        proton: usesDefaultProton ? '' : game.proton || '',
        args: Array.isArray(game.args) ? [...game.args] : [],
        noConhost: game.no_conhost === true,
      },
      protonDefault: usesDefaultProton ? game.proton || '' : null,
      protonDefaultKnown: typeof game.proton_default === 'boolean',
      launchOptions: showOptions ? game.launch_options : null,
      launchReason: showOptions ? game.reason || null : null,
      argsUnknown: false,
      noConhostKnown: true,
      submitting: false,
      error: null,
    };
  }

  /** @param {any} game @param {HTMLElement | null} [trigger] */
  function openEdit(game, trigger = null) {
    if (!game || form?.submitting) return;
    const hasArgs = Array.isArray(game.args);
    const hasNoConhost = typeof game.no_conhost === 'boolean';
    const usesDefaultProton = game.proton_default === true;
    rememberOpener(trigger);
    form = {
      key: `edit:${game.id}:${++formSeq}`,
      mode: 'edit',
      gameId: game.id,
      detectedId: null,
      fingerprint: gameFingerprint(game),
      initial: {
        id: game.id,
        name: game.name || '',
        dir: game.dir || '',
        exe: game.exe || '',
        proton: usesDefaultProton ? '' : game.proton || '',
        args: hasArgs ? [...game.args] : [],
        noConhost: hasNoConhost ? game.no_conhost === true : false,
      },
      protonDefault: usesDefaultProton ? game.proton || '' : null,
      protonDefaultKnown: typeof game.proton_default === 'boolean',
      launchOptions: null,
      launchReason: null,
      argsUnknown: !hasArgs,
      noConhostKnown: hasNoConhost,
      submitting: false,
      error: null,
    };
  }

  /** @param {HTMLElement | null} [trigger] */
  function openAdd(trigger = null) {
    if (form?.submitting) return;
    rememberOpener(trigger);
    form = {
      key: `add:${++formSeq}`,
      mode: 'add',
      gameId: null,
      detectedId: null,
      fingerprint: null,
      initial: { id: '', name: '', dir: '', exe: '', proton: '', args: [], noConhost: false },
      protonDefault: null,
      protonDefaultKnown: false,
      launchOptions: null,
      launchReason: null,
      argsUnknown: false,
      noConhostKnown: true,
      submitting: false,
      error: null,
    };
    openCardId = null;
  }

  function cancelForm() {
    if (form?.submitting) return;
    const opener = formOpener;
    const gameId = form?.gameId ?? null;
    form = null;
    formOpener = null;
    void restoreFormFocus(opener, gameId);
  }

  /** @param {any} payload */
  async function submitForm(payload) {
    const current = form;
    if (!current || current.submitting) return;
    if (formStaleMessage) return;
    if (current.mode !== 'add') {
      const entry = findLocalGame(current.gameId);
      if (!entry || gameFingerprint(entry) !== current.fingerprint) return;
    }
    const base = {
      id: String(payload.id || '').trim(),
      name: String(payload.name || '').trim(),
      dir: String(payload.dir || '').trim(),
      exe: String(payload.exe || '').trim(),
    };
    const protonValue = String(payload.proton || '').trim();
    const argsTouched = payload.argsTouched === true;
    const argsValue = Array.isArray(payload.args) ? payload.args.map((value) => String(value)) : [];
    let operation;
    if (current.mode === 'add') {
      operation = {
        op: 'add_game',
        ...base,
        proton: protonValue,
        no_conhost: payload.noConhost === true,
        ...(argsTouched ? { args: argsValue } : {}),
      };
    } else if (current.mode === 'edit') {
      /** @type {Record<string, any>} */
      const editBase = { ...base };
      if (argsTouched) editBase.args = argsValue;
      if (payload.protonTouched === true) editBase.proton = protonValue;
      if (payload.noConhostTouched === true) editBase.no_conhost = payload.noConhost === true;
      operation = { op: 'confirm_game', ...editBase, edit: true };
    } else {
      operation = {
        op: 'confirm_game',
        ...base,
        ...(payload.protonTouched === true || current.protonDefaultKnown !== true
          ? { proton: protonValue }
          : {}),
        no_conhost: payload.noConhost === true,
        ...(argsTouched ? { args: argsValue } : {}),
        ...(current.detectedId ? { from: current.detectedId } : {}),
      };
    }
    const nextWarnings = copyIdMap(serviceWarnings);
    delete nextWarnings[current.gameId];
    serviceWarnings = nextWarnings;
    form = { ...current, submitting: true, error: null };
    announce(current.mode === 'add' ? `Añadiendo ${base.name}…` : `Guardando ${base.name}…`);
    let result;
    try {
      result = await bridge.request(operation);
    } catch (err) {
      if (!alive) return;
      if (!form || form.key !== current.key) return;
      const error = normalizeError(err);
      const mapped = gameFormError(error);
      form = { ...form, submitting: false, error: mapped };
      announce(`${mapped.title}: ${mapped.code}`);
      if (mapped.unknown && store) void store.refresh('games');
      return;
    }
    if (!alive) return;
    if (!form || form.key !== current.key) return;
    const responseGame =
      result && typeof result === 'object' && result.game && typeof result.game === 'object'
        ? result.game
        : null;
    const resultId =
      typeof responseGame?.id === 'string' && responseGame.id ? responseGame.id : base.id;

    const warning =
      typeof result?.warning === 'string' && result.warning.trim() ? result.warning.trim() : '';
    if (warning) {
      serviceWarnings = copyIdMap({
        ...serviceWarnings,
        [resultId]: {
          kind: 'info',
          title: 'Aviso del servicio (texto de ocd, en inglés)',
          body: warning,
        },
      });
    }

    const linkHint =
      result && typeof result === 'object' && result.link_hint && typeof result.link_hint === 'object'
        ? result.link_hint
        : null;
    const shortcuts = Array.isArray(linkHint?.shortcuts)
      ? linkHint.shortcuts.filter(
          (item) => item && typeof item.id === 'string' && typeof item.name === 'string',
        )
      : [];
    const hintMessage =
      (typeof linkHint?.message === 'string' && linkHint.message) ||
      (typeof result?.hint === 'string' && result.hint) ||
      '';
    if (shortcuts.length > 0) {
      linkHints = copyIdMap({
        ...linkHints,
        [resultId]: {
          gameId: resultId,
          shortcuts,
          message: hintMessage,
          connectionSession,
        },
      });
    }
    const savedName =
      typeof responseGame?.name === 'string' && responseGame.name
        ? responseGame.name
        : base.name || resultId;
    const savedState =
      typeof responseGame?.state === 'string' && responseGame.state ? responseGame.state : '';
    const savedStateText =
      savedState === 'ready' ? 'listo' : savedState === 'unavailable' ? 'no disponible' : 'pendiente';
    const savedMessage =
      current.mode === 'add'
        ? `Juego ${savedName} añadido a la lista`
        : current.mode === 'edit' && savedState === 'ready'
          ? `Juego ${savedName} guardado y sigue listo`
          : `Juego ${savedName} guardado como ${savedStateText}`;
    announce([savedMessage, hintMessage, warning].filter(Boolean).join('. '));
    const opener = formOpener;
    form = null;
    formOpener = null;
    await refreshGamesFresh();
    await restoreFormFocus(opener, resultId);
  }

  /** @param {string} gameId @param {string} shortcutId */
  async function linkShortcut(gameId, shortcutId) {
    const hint = linkHints[gameId];
    if (!hint || linkBusy[gameId]) return;
    const shortcut = hint.shortcuts.find((item) => item.id === shortcutId) ?? null;
    if (!shortcut) return;
    if (viewState.connection !== 'ready' || viewState.ready !== true) {
      const content = gameFormError(
        normalizeError({ code: 'transport', message: 'the connection to the service was lost' }),
      );
      linkNotices = copyIdMap({
        ...linkNotices,
        [gameId]: { kind: 'err', ...content },
      });
      announce(`${content.title}: ${content.code}`);
      if (store) void store.refresh('games');
      return;
    }
    const live = findLocalGame(gameId);
    if (!live || live.detected === true) {
      const mapped = gameFormError(
        normalizeError({
          code: 'game_not_found',
          message: `game '${gameId}' is no longer in the list`,
        }),
      );
      linkNotices = copyIdMap({
        ...linkNotices,
        [gameId]: { kind: 'err', ...mapped },
      });
      announce(`${mapped.title}: ${mapped.code}`);
      if (store) void store.refresh('games');
      return;
    }
    linkBusy = copyIdMap({ ...linkBusy, [gameId]: true });
    const operation = {
      op: 'confirm_game',
      id: gameId,
      name: live.name,
      dir: live.dir,
      exe: live.exe,
      from: shortcutId,
      edit: true,
    };
    announce(`Vinculando con ${shortcut.name}…`);
    try {
      const result = await bridge.request(operation);
      if (!alive) return;
      const warning =
        typeof result?.warning === 'string' && result.warning.trim() ? result.warning.trim() : '';
      if (warning) {
        serviceWarnings = copyIdMap({
          ...serviceWarnings,
          [gameId]: {
            kind: 'info',
            title: 'Aviso del servicio (texto de ocd, en inglés)',
            body: warning,
          },
        });
      }
      const nextHints = copyIdMap(linkHints);
      delete nextHints[gameId];
      linkHints = nextHints;
      const linkedState =
        result && typeof result === 'object' && result.game && typeof result.game === 'object'
          ? result.game.state
          : null;
      const linkedBody =
        linkedState === 'ready'
          ? `El juego quedó vinculado con ${shortcut.name} y sigue listo.`
          : `El juego quedó vinculado con ${shortcut.name}.`;
      linkNotices = copyIdMap({
        ...linkNotices,
        [gameId]: {
          kind: 'ok',
          title: 'Acceso directo vinculado',
          body: linkedBody,
          detail: null,
          code: null,
        },
      });
      announce(
        linkedState === 'ready'
          ? `Juego vinculado con ${shortcut.name} y sigue listo`
          : `Juego vinculado con ${shortcut.name}`,
      );
      await refreshGamesFresh();
    } catch (err) {
      if (!alive) return;
      const error = normalizeError(err);
      const mapped = gameFormError(error);
      linkNotices = copyIdMap({
        ...linkNotices,
        [gameId]: { kind: 'err', ...mapped },
      });
      announce(`${mapped.title}: ${mapped.code}`);
      if (mapped.unknown && store) void store.refresh('games');
    } finally {
      const nextBusy = copyIdMap(linkBusy);
      delete nextBusy[gameId];
      linkBusy = nextBusy;
    }
  }

  /**
   * @param {any} facts
   * @param {any} [state]
   */
  function removalStillValid(facts, state = viewState) {
    return removalConfirmationValid(facts, {
      connection: state.connection,
      ready: state.ready === true,
      connectionSession,
      game: findLocalGame(facts.gameId, state),
    });
  }

  /** @param {any} game @param {HTMLButtonElement | null} trigger */
  function requestRemove(game, trigger) {
    if (!game || game.detected === true) return;
    const gameId = game.id;
    const facts = {
      gameId,
      detected: false,
      fingerprint: gameFingerprint(game),
      connectionSession,
    };
    const triggerEl = trigger && trigger.isConnected ? trigger : null;
    openConfirmDialog({
      kicker: 'Quitar juego',
      confirmLabel: 'Sí, quitar de la lista',
      cancelLabel: 'Cancelar',
      danger: true,
      title: () => `Quitar ${gameName(findLocalGame(gameId) || game)} de la lista`,
      body: () => {
        const label = gameName(findLocalGame(gameId) || game);
        return `Se quitará ${label} de la configuración del PC. Quitar de la lista solo borra la configuración: no borra el juego ni tus partidas. Si una consola encendida lo tiene montado, el servicio rechazará quitarlo hasta que la apagues. Si venía de un acceso directo de Steam, volverá a aparecer como detectado.`;
      },
      valid: (state) => removalStillValid(facts, state),
      onConfirm: () => acceptRemove(facts),
      onCancel: () => void restoreFocus(triggerEl),
    });
  }

  /** @param {HTMLButtonElement | null} trigger */
  async function restoreFocus(trigger) {
    await tick();
    if (!alive || dialogOpen) return;
    if (trigger && trigger.isConnected && !trigger.disabled) trigger.focus();
  }

  /** @param {any} facts */
  async function acceptRemove(facts) {
    if (!removalStillValid(facts)) return;
    if (removing[facts.gameId]) return;
    const game = findLocalGame(facts.gameId);
    if (!game || game.detected === true) return;
    const label = gameName(game);
    removing = copyIdMap({ ...removing, [facts.gameId]: true });
    const nextFeedback = copyIdMap(removeFeedback);
    delete nextFeedback[facts.gameId];
    removeFeedback = nextFeedback;
    announce(`Quitando ${label} de la lista…`);
    try {
      await bridge.request({ op: 'remove_game', id: facts.gameId });
    } catch (err) {
      if (!alive) return;
      const nextRemoving = copyIdMap(removing);
      delete nextRemoving[facts.gameId];
      removing = nextRemoving;
      const error = normalizeError(err);
      const content = removeErrorMessage(error);
      removeFeedback = copyIdMap({
        ...removeFeedback,
        [facts.gameId]: { gameId: facts.gameId, content },
      });
      announce(`${content.title}: ${content.code}`);
      if (content.unknown && store) void store.refresh('games');
      else if (error.code === 'game_not_found') await refreshGamesFresh();
      return;
    }
    if (!alive) return;
    const nextRemoving = copyIdMap(removing);
    delete nextRemoving[facts.gameId];
    removing = nextRemoving;
    announce(`Juego ${label} quitado de la lista`);
    await refreshGamesFresh();
  }

  /** @param {any} game */
  function attemptFor(game) {
    const stored = attempts[game.id];
    if (stored) return stored;
    const external = externalAttempt(game, viewState.consoles);
    if (!external) return null;
    return {
      phase: 'opened',
      token: `external:${external.key}:${connectionSession}:${viewState.resyncSeq ?? 0}`,
      gameId: game.id,
      name: gameName(game),
      external: true,
      source: external.source,
      seen: external.key,
      consoleIndex: external.consoleIndex,
      consoleName: external.consoleName,
      fingerprint: gameFingerprint(game),
      connectionSession,
      resyncSeq: viewState.resyncSeq ?? 0,
    };
  }

  /** @param {any} game @param {number} consoleIndex @param {string} profileId */
  async function startTest(game, consoleIndex, profileId) {
    if (!game || viewState.connection !== 'ready' || viewState.ready !== true) return;
    const currentAttempt = attemptFor(game);
    if (
      currentAttempt &&
      ['starting', 'opened', 'submitting'].includes(currentAttempt.phase)
    ) {
      return;
    }
    const consoleItem = (Array.isArray(viewState.consoles) ? viewState.consoles : []).find(
      (item) => item && item.index === consoleIndex,
    );
    if (!consoleItem || consoleReason(consoleItem)) return;
    const choice = profileChoices(viewState.profiles, consoleItem).find(
      (item) => item.profile.id === profileId && item.valid,
    );
    if (!choice) return;
    const token = ++attemptSeq;
    const name = gameName(game);
    const consoleName =
      typeof consoleItem.name === 'string' && consoleItem.name
        ? consoleItem.name
        : `Consola ${consoleIndex}`;
    const attempt = {
      phase: 'starting',
      token,
      gameId: game.id,
      name,
      external: false,
      consoleIndex,
      consoleName,
      profileId,
      fingerprint: gameFingerprint(game),
      connectionSession,
      resyncSeq: viewState.resyncSeq ?? 0,
      content: null,
    };
    attempts = copyIdMap({ ...attempts, [game.id]: attempt });
    announce(`Probando ${name} en ${consoleName}…`);
    try {
      await bridge.request({
        op: 'test_game',
        console: consoleIndex,
        id: game.id,
        profile: profileId,
      });
    } catch (err) {
      if (!alive) return;
      const current = attempts[game.id];
      if (!current || current.token !== token || current.phase !== 'starting') return;
      const error = normalizeError(err);
      const mapped = testErrorMessage(error, { result: false });
      attempts = copyIdMap({
        ...attempts,
        [game.id]: {
          ...current,
          token: token + 1,
          phase: mapped.unknown ? 'unknown' : 'failed',
          content: mapped,
        },
      });
      announce(`${mapped.title}: ${mapped.code}`);
      if (mapped.unknown && store) void store.refresh('games');
      return;
    }
    if (!alive) return;
    const current = attempts[game.id];
    if (!current || current.token !== token || current.phase !== 'starting') return;
    attempts = copyIdMap({
      ...attempts,
      [game.id]: { ...current, phase: 'opened' },
    });
    announce(`Se abrió ${name} en ${consoleName}; ¿funcionó?`);
  }

  /** @param {any} game @param {{ worked: boolean, reason?: string }} outcome */
  async function submitResult(game, outcome) {
    if (!game || viewState.connection !== 'ready' || viewState.ready !== true) return;
    const current = attemptFor(game);
    if (!current || current.phase !== 'opened') return;
    if (current.connectionSession !== connectionSession) return;
    if ((current.resyncSeq ?? 0) !== (viewState.resyncSeq ?? 0)) return;
    const liveGame = findLocalGame(game.id);
    if (!liveGame || stateKey(liveGame) !== 'pending') return;
    if (gameFingerprint(liveGame) !== current.fingerprint) return;

    const token = ++attemptSeq;
    const worked = outcome.worked === true;
    const reasonText = worked ? '' : String(outcome.reason || '').trim();
    const operation = { op: 'test_game_result', id: game.id, worked };
    if (!worked && reasonText) operation.reason = reasonText;
    const nextAttempt = {
      ...current,
      phase: 'submitting',
      token,
      external: current.external === true,
      consoleIndex: Number.isInteger(current.consoleIndex) ? current.consoleIndex : null,
      consoleName: current.consoleName || null,
      name: current.name || gameName(game),
      fingerprint: current.fingerprint,
      connectionSession,
      resyncSeq: viewState.resyncSeq ?? 0,
      reasonSent: reasonText,
      worked,
      content: null,
    };
    attempts = copyIdMap({ ...attempts, [game.id]: nextAttempt });
    announce('Enviando resultado de la prueba…');
    let result;
    try {
      result = await bridge.request(operation);
    } catch (err) {
      if (!alive) return;
      const now = attempts[game.id];
      if (!now || now.token !== token || now.phase !== 'submitting') return;
      const error = normalizeError(err);
      const mapped = testErrorMessage(error, { result: true });
      attempts = copyIdMap({
        ...attempts,
        [game.id]: {
          ...now,
          token: token + 1,
          phase: mapped.unknown ? 'unknown' : 'refused',
          content: mapped,
        },
      });
      announce(`${mapped.title}: ${mapped.code}`);
      if (
        mapped.unknown ||
        error.code === 'game_not_found' ||
        error.code === 'game_not_pending' ||
        error.code === 'game_not_ready'
      ) {
        if (store) void store.refresh('games');
      }
      return;
    }
    if (!alive) return;
    const now = attempts[game.id];
    if (!now || now.token !== token || now.phase !== 'submitting') return;
    const name = now.name || gameName(game);
    if (worked) {
      const content = {
        title: `La prueba de ${name} funcionó`,
        body: 'El juego quedó listo para todas las consolas.',
      };
      attempts = copyIdMap({
        ...attempts,
        [game.id]: { ...now, phase: 'approved', content },
      });
      announce(`La prueba de ${name} funcionó: el juego quedó listo`);
    } else {
      const responseReason =
        typeof result?.game?.reason === 'string' && result.game.reason
          ? result.game.reason
          : now.reasonSent || 'the test launch did not work';
      const content = {
        title: `La prueba de ${name} no salió bien`,
        body: `${responseReason} El juego sigue pendiente y las consolas todavía no lo ven.`,
        detail: null,
        code: null,
      };
      attempts = copyIdMap({
        ...attempts,
        [game.id]: { ...now, phase: 'not-worked', content },
      });
      announce(`La prueba de ${name} no salió bien`);
    }
    await refreshGamesFresh();
  }

  /** @param {string} gameId */
  function isPreparingPrefix(gameId) {
    const consoles = Array.isArray(viewState.consoles) ? viewState.consoles : [];
    return consoles.some((item) => {
      const game = item?.session?.game;
      return (
        game &&
        typeof game === 'object' &&
        game.source === 'local' &&
        game.id === gameId &&
        game.stage === 'preparing_prefix'
      );
    });
  }

  function argsSummary(game) {
    if (!Array.isArray(game.args)) return null;
    if (game.args.length === 0) return 'Sin argumentos';
    return game.args.join(' · ');
  }
</script>

<div class="page">
  <div class="page-head">
    <div>
      <div class="kicker">Juegos</div>
      <h1>Juegos añadidos a mano</h1>
      <p class="lede">
        Juegos instalados en el PC que no vienen de Steam. Se detectan solos; confirma la carpeta, el
        ejecutable, el Proton y los argumentos, pruébalo una vez y solo entonces las consolas lo
        podrán abrir.
      </p>
    </div>
    <div class="head-actions">
      <button
        type="button"
        class="btn"
        disabled={rescanBusy}
        aria-busy={rescanBusy ? 'true' : undefined}
        onclick={rescanGames}
      >
        {rescanBusy ? 'Buscando…' : 'Buscar juegos'}
      </button>
      <button type="button" class="btn primary" onclick={(event) => openAdd(event.currentTarget)}>+ Añadir a mano</button>
    </div>
  </div>

  <p class="small quiet games-note">
    Los juegos de Steam aparecen solos en las consolas; aquí solo se listan los juegos locales que
    no vienen de Steam.
  </p>

  {#if gamesError}
    <div class="notice err card-notice" role="alert">
      <div>
        <div class="n-title">{gamesError.title}</div>
        <div class="n-body">{gamesError.body}</div>
        {#if gamesError.detail}
          <div class="detail-line">Detalle: {gamesError.detail}</div>
        {/if}
        <div class="detail-line">Código: {gamesError.code}</div>
        <div class="btn-row game-actions">
          <button type="button" class="btn small" onclick={retryGames}>Reintentar</button>
        </div>
      </div>
    </div>
  {/if}

  {#if rescanError}
    <div class="notice err card-notice" role="alert">
      <div>
        <div class="n-title">{rescanError.title}</div>
        <div class="n-body">{rescanError.body}</div>
        {#if rescanError.detail}
          <div class="detail-line">Detalle: {rescanError.detail}</div>
        {/if}
        <div class="detail-line">Código: {rescanError.code}</div>
      </div>
    </div>
  {/if}

  {#if form && form.mode === 'add'}
    <div class="panel create-panel game-add-panel">
      {#key form.key}
        <GameForm
          mode="add"
          initial={form.initial}
          launchOptions={null}
          launchReason={null}
          protonDefault={null}
          argsUnknown={false}
          staleMessage={null}
          busy={form.submitting}
          error={form.error}
          onSubmit={submitForm}
          onCancel={cancelForm}
        />
      {/key}
    </div>
  {/if}

  {#if localList.length === 0 && !(form && form.mode === 'add')}
    <div class="empty-card">
      <div class="kicker">Sin juegos locales</div>
      <h2>No hay juegos añadidos a mano</h2>
      <p>
        Si instalas uno fuera de Steam o tienes un acceso directo no-Steam de Steam, aparecerá aquí
        para confirmarlo y probarlo. Los juegos de Steam aparecen solos en las consolas.
      </p>
    </div>
  {/if}

  {#each [{ key: 'pending', title: 'Pendientes', sub: 'Detectados o confirmados que todavía no están listos para las consolas.' }, { key: 'unavailable', title: 'No disponibles', sub: 'Las consolas no los listan mientras sigan así.' }, { key: 'ready', title: 'Listos', sub: 'Las consolas pueden abrirlos.' }] as group (group.key)}
    {#if groups[group.key].length > 0}
      <section class="game-group" data-group={group.key}>
        <div class="game-group-head">
          <h2>{group.title}</h2>
          <p class="small muted">{group.sub}</p>
        </div>
        {#each groups[group.key] as game (game.id)}
          <GameCard {game} expanded={openCardId === game.id} onToggle={toggleCard}>
            {#if form && form.mode !== 'add' && form.gameId === game.id}
              {#key form.key}
                <GameForm
                  mode={form.mode}
                  initial={form.initial}
                  launchOptions={form.launchOptions}
                  launchReason={form.launchReason}
                  protonDefault={form.protonDefault}
                  argsUnknown={form.argsUnknown}
                  staleMessage={formStaleMessage}
                  busy={form.submitting}
                  error={form.error}
                  onSubmit={submitForm}
                  onCancel={cancelForm}
                />
              {/key}
            {:else}
              {#if removeFeedback[game.id]}
                <div class="notice err card-notice" role="alert" data-remove-feedback>
                  <div>
                    <div class="n-title">{removeFeedback[game.id].content.title}</div>
                    <div class="n-body">{removeFeedback[game.id].content.body}</div>
                    {#if removeFeedback[game.id].content.detail}
                      <div class="detail-line">Detalle: {removeFeedback[game.id].content.detail}</div>
                    {/if}
                    <div class="detail-line">Código: {removeFeedback[game.id].content.code}</div>
                  </div>
                </div>
              {/if}

              {#if serviceWarnings[game.id]}
                <div class="notice card-notice" role="status" data-service-warning>
                  <div>
                    <div class="n-title">{serviceWarnings[game.id].title}</div>
                    <div class="n-body">{serviceWarnings[game.id].body}</div>
                  </div>
                </div>
              {/if}

              {#if linkNotices[game.id]}
                <div
                  class={`notice ${linkNotices[game.id].kind === 'err' ? 'err' : 'ok'} card-notice`}
                  role={linkNotices[game.id].kind === 'err' ? 'alert' : 'status'}
                >
                  <div>
                    <div class="n-title">{linkNotices[game.id].title}</div>
                    <div class="n-body">{linkNotices[game.id].body}</div>
                    {#if linkNotices[game.id].detail}
                      <div class="detail-line">Detalle: {linkNotices[game.id].detail}</div>
                    {/if}
                    {#if linkNotices[game.id].code}
                      <div class="detail-line">Código: {linkNotices[game.id].code}</div>
                    {/if}
                  </div>
                </div>
              {/if}

              {#if stateKey(game) === 'pending'}
                {#if game.detected === true}
                  <div class="notice card-notice" role="status">
                    <div>
                      <div class="n-title">Detectado en el PC, todavía no confirmado</div>
                      <div class="n-body">
                        Revisa los datos detectados y confírmalos. Después pruébalo una vez en una
                        consola; hasta entonces las consolas no lo ven.
                      </div>
                      {#if game.reason}
                        <div class="detail-line">
                          Aviso de detección (texto de ocd, en inglés): {game.reason}
                        </div>
                      {/if}
                    </div>
                  </div>
                  {#if shouldShowLaunchOptions(game)}
                    <div class="card-soft game-launch-options" data-launch-options>
                      <div class="small muted game-launch-title">
                        Opciones de lanzamiento del acceso directo
                      </div>
                      <code class="cmd game-launch-text">{game.launch_options || '(sin opciones)'}</code>
                      <div class="detail-line">
                        El servicio no pudo convertirlas en argumentos (texto de ocd, en inglés): {game.reason || 'El servicio no explicó el motivo.'}
                      </div>
                    </div>
                  {/if}
                {:else if game.reason}
                  <div class="notice err card-notice" role="alert">
                    <div>
                      <div class="n-title">La prueba no salió bien</div>
                      <div class="small muted">Motivo (texto de ocd, en inglés):</div>
                      <div class="n-body">{game.reason}</div>
                      <div class="n-body">
                        El juego sigue pendiente y las consolas todavía no lo ven.
                      </div>
                    </div>
                  </div>
                {:else}
                  <div class="notice card-notice" role="status">
                    <div>
                      <div class="n-title">Pendiente de probar</div>
                      <div class="n-body">
                        Este juego está confirmado pero aún no se ha probado. Las consolas no lo
                        verán hasta que la prueba funcione.
                      </div>
                    </div>
                  </div>
                {/if}
              {:else if stateKey(game) === 'unavailable'}
                <div class="notice err card-notice" role="alert">
                  <div>
                    <div class="n-title">Este juego no está disponible</div>
                    {#if game.reason}
                      <div class="small muted">Motivo (texto de ocd, en inglés):</div>
                      <div class="detail-line">{game.reason}</div>
                    {:else}
                      <div class="n-body">El servicio no explicó el motivo.</div>
                    {/if}
                    <div class="n-body">Las consolas no lo listan mientras tanto.</div>
                  </div>
                </div>
              {:else}
                <div class="notice ok card-notice" role="status">
                  <div>
                    <div class="n-title">Listo: las consolas pueden abrir {gameName(game)}</div>
                    <div class="n-body">
                      La prueba abrió el juego correctamente. Desde ahora las consolas lo pueden
                      abrir.
                    </div>
                  </div>
                </div>
                {#if attempts[game.id]?.phase === 'approved'}
                  <div class="notice ok card-notice" role="status">
                    <div>
                      <div class="n-title">{attempts[game.id].content?.title}</div>
                      <div class="n-body">{attempts[game.id].content?.body}</div>
                    </div>
                  </div>
                {/if}
              {/if}

              <dl class="game-summary">
                <dt>Carpeta</dt>
                <dd>{game.dir || '—'}</dd>
                <dt>Ejecutable</dt>
                <dd>{game.exe || '—'}</dd>
                <dt>Proton</dt>
                <dd>{protonLabel(game.proton, game.proton_default === true)}</dd>
                {#if game.prefix_installed === true}
                  <dt>Instalación</dt>
                  <dd>
                    Dentro de un prefijo de Steam: cada perfil prepara su propio prefijo la primera vez y
                    no recibe las partidas del PC salvo que las importes.
                  </dd>
                {/if}
                {#if argsSummary(game) !== null}
                  <dt>Argumentos</dt>
                  <dd>{argsSummary(game)}</dd>
                {/if}
                <dt>Origen</dt>
                <dd>{gameSourceLabel(game)}</dd>
              </dl>

              {#if linkHints[game.id]}
                <div class="card-soft link-hint" data-link-hint>
                  <div class="small muted">Acceso directo detectado en la misma carpeta</div>
                  <p class="small">{linkHints[game.id].message}</p>
                  <div class="btn-row">
                    {#each linkHints[game.id].shortcuts as shortcut (shortcut.id)}
                      <button
                        type="button"
                        class="btn small"
                        disabled={Boolean(linkBusy[game.id])}
                        aria-busy={linkBusy[game.id] ? 'true' : undefined}
                        onclick={() => linkShortcut(game.id, shortcut.id)}
                      >
                        {linkBusy[game.id] ? 'Vinculando…' : `Vincular con ${shortcut.name || shortcut.id}`}
                      </button>
                    {/each}
                  </div>
                </div>
              {/if}

              <div class="btn-row game-actions">
                {#if game.detected === true}
                  {#if stateKey(game) === 'pending'}
                    <button type="button" class="btn small primary" onclick={(event) => openConfirm(game, event.currentTarget)}>
                      Confirmar datos
                    </button>
                  {:else if stateKey(game) === 'unavailable'}
                    <button type="button" class="btn small primary" onclick={(event) => openConfirm(game, event.currentTarget)}>
                      Revisar y confirmar
                    </button>
                  {/if}
                {:else}
                  <button type="button" class="btn small primary" onclick={(event) => openEdit(game, event.currentTarget)}>
                    {stateKey(game) === 'ready'
                      ? 'Editar datos y volver a probar'
                      : stateKey(game) === 'unavailable'
                        ? 'Corregir datos'
                        : 'Editar datos'}
                  </button>
                  <button
                    type="button"
                    class="btn small danger"
                    disabled={Boolean(removing[game.id])}
                    aria-busy={removing[game.id] ? 'true' : undefined}
                    onclick={(event) => requestRemove(game, event.currentTarget)}
                  >
                    {removing[game.id] ? 'Quitando…' : 'Quitar de la lista'}
                  </button>
                {/if}
              </div>

              {#if !game.detected && stateKey(game) === 'pending'}
                <GameTestPanel
                  {game}
                  consoles={viewState.consoles}
                  profiles={viewState.profiles}
                  attempt={liveAttempts[game.id]}
                  preparingPrefix={isPreparingPrefix(game.id)}
                  connected={viewState.connection === 'ready' && viewState.ready === true}
                  onStart={(consoleIndex, profileId) => startTest(game, consoleIndex, profileId)}
                  onResult={(outcome) => submitResult(game, outcome)}
                />
              {/if}
            {/if}
          </GameCard>
        {/each}
      </section>
    {/if}
  {/each}

  <p class="small quiet games-foot">
    Las consolas solo listan los juegos listos. Un juego que falla la prueba sigue pendiente con el
    motivo a la vista.
  </p>
</div>
