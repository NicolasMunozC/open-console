<script>
  import { onMount, tick } from 'svelte';
  import ProfileCard from '../components/ProfileCard.svelte';
  import ProfileSaves from '../components/ProfileSaves.svelte';
  import NewProfileForm from '../components/NewProfileForm.svelte';
  import { normalizeError } from '../lib/errors.js';
  import { shouldRestoreFocus } from '../lib/focus.js';
  import {
    importErrorMessage,
    isConnectionLoss,
    profileStateLine,
  } from '../lib/profiles.js';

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
   * @typedef {{ loading: boolean, loaded: boolean, games: any[], error: ErrorShape | null, refetchPending: boolean }} SavesEntry
   * @typedef {{ status: 'busy' | 'done' | 'error' | 'unknown', source: string, id: string, name: string, from: string | null, startedAt: number, error: ErrorShape | null, result: any }} ImportEntry
   */

  let selectedProfileId = $state(/** @type {string | null} */ (null));
  let createOpen = $state(false);
  let saves = $state(/** @type {Record<string, SavesEntry>} */ ({}));
  let imports = $state(/** @type {Record<string, ImportEntry>} */ ({}));
  let now = $state(Date.now());
  let alive = false;
  let lastReady = false;

  /** @type {Map<string, number>} */
  const profileEpochs = new Map();
  /** @type {Set<string>} */
  const knownProfileIds = new Set();
  /** @type {Set<string>} */
  const importInFlight = new Set();
  /** @type {Map<string, number>} */
  const savesInflight = new Map();
  /** @type {Map<string, number>} */
  const savesSeq = new Map();

  const profiles = $derived(Array.isArray(viewState.profiles) ? viewState.profiles : []);
  const selectedProfile = $derived(
    profiles.find((profile) => profile && profile.id === selectedProfileId) ?? null,
  );
  const profileRows = $derived(
    profiles.map((profile) => ({ profile, entry: imports[profile.id] ?? null })),
  );

  onMount(() => {
    alive = true;
    return () => {
      alive = false;
      importInFlight.clear();
    };
  });

  function profileExists(id) {
    return (viewState.profiles || []).some((profile) => profile && profile.id === id);
  }

  function profileFor(id) {
    return (viewState.profiles || []).find((profile) => profile && profile.id === id) ?? null;
  }

  function gameFor(profileId, source, id) {
    const entry = saves[profileId];
    if (!entry || !Array.isArray(entry.games)) return null;
    return entry.games.find((game) => game && game.source === source && game.id === id) ?? null;
  }

  function sameProfile(id, epoch) {
    return profileExists(id) && (profileEpochs.get(id) || 0) === epoch;
  }

  function dropImport(id) {
    if (!imports[id]) return;
    const next = { ...imports };
    delete next[id];
    imports = next;
  }

  $effect(() => {
    const list = profiles;
    const ids = new Set(list.map((profile) => profile.id));
    for (const id of [...knownProfileIds]) {
      if (!ids.has(id)) {
        profileEpochs.set(id, (profileEpochs.get(id) || 0) + 1);
        knownProfileIds.delete(id);
      }
    }
    for (const id of ids) knownProfileIds.add(id);

    let importsChanged = false;
    const nextImports = { ...imports };
    for (const id of Object.keys(nextImports)) {
      if (!ids.has(id)) {
        delete nextImports[id];
        importsChanged = true;
      }
    }
    if (importsChanged) imports = nextImports;

    let savesChanged = false;
    const nextSaves = { ...saves };
    for (const id of Object.keys(nextSaves)) {
      if (!ids.has(id)) {
        delete nextSaves[id];
        savesChanged = true;
      }
    }
    if (savesChanged) saves = nextSaves;

    if (selectedProfileId && !ids.has(selectedProfileId)) {
      selectedProfileId = list.length > 0 ? list[0].id : null;
    } else if (!selectedProfileId && list.length > 0) {
      selectedProfileId = list[0].id;
    }
  });

  $effect(() => {
    const busy = Object.values(imports).some((entry) => entry && entry.status === 'busy');
    if (!busy) return;
    now = Date.now();
    const timer = setInterval(() => {
      now = Date.now();
    }, 1000);
    return () => clearInterval(timer);
  });

  $effect(() => {
    const ready = viewState.connection === 'ready' && viewState.ready === true;
    if (ready !== lastReady) {
      lastReady = ready;
      if (ready) {
        let changed = false;
        const next = { ...saves };
        for (const id of Object.keys(next)) {
          if (next[id]) {
            next[id] = { ...next[id], refetchPending: true };
            changed = true;
          }
        }
        if (changed) saves = next;
      }
    }
    const profile = selectedProfile;
    if (!ready || !profile) return;
    const entry = saves[profile.id];
    if (!entry) {
      void loadSaves(profile.id);
    } else if (entry.refetchPending && !entry.loading) {
      void loadSaves(profile.id);
    }
  });

  /**
   * @param {string} profileId
   */
  async function loadSaves(profileId) {
    if (!alive || !profileExists(profileId)) return;
    const epoch = profileEpochs.get(profileId) || 0;
    const seq = (savesSeq.get(profileId) || 0) + 1;
    savesSeq.set(profileId, seq);
    savesInflight.set(profileId, seq);
    const previous = saves[profileId];
    saves = {
      ...saves,
      [profileId]: {
        loading: true,
        loaded: Boolean(previous?.loaded),
        games: previous?.games || [],
        error: null,
        refetchPending: false,
      },
    };
    let nextEntry = null;
    try {
      const result = await bridge.request({ op: 'profile_saves', profile: profileId });
      if (!alive || savesSeq.get(profileId) !== seq) return;
      if (!sameProfile(profileId, epoch)) return;
      const games =
        result && typeof result === 'object' && Array.isArray(result.games)
          ? result.games.filter((game) => game && typeof game === 'object')
          : [];
      nextEntry = { loading: false, loaded: true, games, error: null };
    } catch (err) {
      if (!alive || savesSeq.get(profileId) !== seq) return;
      if (!sameProfile(profileId, epoch)) return;
      const error = normalizeError(err);
      nextEntry = {
        loading: false,
        loaded: true,
        games: saves[profileId]?.games || [],
        error,
      };
      if (error.code === 'profile_not_found' && store) void store.refresh('profiles');
    } finally {
      if (savesInflight.get(profileId) === seq) savesInflight.delete(profileId);
    }
    if (!nextEntry || !alive) return;
    if (savesSeq.get(profileId) !== seq) return;
    if (!sameProfile(profileId, epoch)) return;
    const pending = saves[profileId]?.refetchPending === true;
    saves = {
      ...saves,
      [profileId]: { ...nextEntry, refetchPending: pending },
    };
  }

  /**
   * @param {string} profileId
   */
  function refreshSaves(profileId) {
    if (!alive) return;
    const ready = viewState.connection === 'ready' && viewState.ready === true;
    const existing = saves[profileId];
    if (!ready || savesInflight.has(profileId)) {
      if (existing) {
        saves = { ...saves, [profileId]: { ...existing, refetchPending: true } };
      }
      return;
    }
    void loadSaves(profileId);
  }

  /**
   * @param {string} profileId
   */
  function reloadSaves(profileId) {
    if (!alive || !profileFor(profileId)) return;
    if (saves[profileId]?.loading) return;
    refreshSaves(profileId);
  }

  /**
   * @param {{ name: string, id: string, home: string }} payload
   */
  async function createProfile(payload) {
    try {
      const result = await bridge.request({
        op: 'add_profile',
        id: payload.id,
        name: payload.name,
        home: payload.home,
      });
      if (!alive) return { ok: true };
      const created =
        result && typeof result === 'object' && result.profile && typeof result.profile === 'object'
          ? result.profile
          : null;
      const createdId = typeof created?.id === 'string' && created.id ? created.id : payload.id;
      const createdName =
        typeof created?.name === 'string' && created.name ? created.name : payload.name;
      announce(`Perfil ${createdName} creado`);
      if (store && viewState.connection === 'ready') {
        await store.refresh('profiles');
      }
      if (!alive) return { ok: true };
      createOpen = false;
      selectedProfileId = createdId;
      return { ok: true };
    } catch (err) {
      return { ok: false, error: normalizeError(err) };
    }
  }

  function toggleCreate() {
    createOpen = !createOpen;
  }

  /** @param {string} id */
  function selectProfile(id) {
    selectedProfileId = id;
    createOpen = false;
  }

  /**
   * @param {any} profile
   * @param {{ status: string } | null} entry
   */
  function stateFor(profile, entry) {
    return profileStateLine(profile, entry);
  }

  /**
   * @param {HTMLButtonElement | null} button
   */
  async function restoreFocus(button) {
    await tick();
    if (!alive || dialogOpen) return;
    if (button && button.isConnected && !button.disabled) button.focus();
  }

  /**
   * @param {HTMLButtonElement | null} button
   * @param {boolean} hadFocus
   */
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

  /**
   * @param {any} profile
   * @param {any} game
   * @param {string | null} from
   * @param {HTMLButtonElement | null} trigger
   */
  function requestImport(profile, game, from, trigger) {
    if (!profile || !game) return;
    if (importInFlight.has(profile.id) || imports[profile.id]?.status === 'busy') return;
    const fromPath = typeof from === 'string' && from.trim() ? from.trim() : null;
    if (game.source === 'local' && !fromPath) return;
    if (game.in_profile === true) {
      askReplace(profile, game, fromPath, trigger);
      return;
    }
    void executeImport({
      profileId: profile.id,
      source: game.source,
      id: game.id,
      name: game.name || 'este juego',
      from: fromPath,
      replace: false,
      trigger,
    });
  }

  /**
   * @param {any} profile
   * @param {any} game
   * @param {string | null} from
   * @param {HTMLButtonElement | null} trigger
   */
  function askReplace(profile, game, from, trigger) {
    const profileId = profile.id;
    const profileName = profile.name || profile.id;
    const source = game.source;
    const gameId = game.id;
    const gameName = game.name || 'este juego';
    const triggerEl = trigger && trigger.isConnected ? trigger : null;
    openConfirm({
      kicker: 'Importar partidas',
      confirmLabel: 'Sí, reemplazar partidas',
      cancelLabel: 'Cancelar',
      danger: false,
      title: (state) => {
        const current = (state.profiles || []).find((entry) => entry && entry.id === profileId);
        const name = current?.name || profileName;
        return `Ya hay partidas de ${gameName} en el perfil de ${name}`;
      },
      body: (state) => {
        const current = (state.profiles || []).find((entry) => entry && entry.id === profileId);
        const name = current?.name || profileName;
        const sourceText =
          source === 'local' && from
            ? `la carpeta «${from}» del PC`
            : 'las que están en el PC';
        return `Se reemplazarán las partidas de ${gameName} en el perfil de ${name} por ${sourceText}. La copia que ya hay en el perfil no se borra nunca: se guarda como copia de seguridad. El PC no se toca; el perfil queda reservado mientras dura la copia y no se puede usar en una consola.`;
      },
      valid: (state) =>
        (state.profiles || []).some((entry) => entry && entry.id === profileId),
      onConfirm: () => {
        acceptReplace(profileId, source, gameId, gameName, from);
      },
      onCancel: () => {
        void restoreFocus(triggerEl);
      },
    });
  }

  /**
   * @param {string} profileId
   * @param {string} source
   * @param {string} gameId
   * @param {string} gameName
   * @param {string | null} from
   */
  function acceptReplace(profileId, source, gameId, gameName, from) {
    const profile = profileFor(profileId);
    if (!profile) return;
    if (importInFlight.has(profileId) || imports[profileId]?.status === 'busy') return;
    const game = gameFor(profileId, source, gameId);
    if (!game) return;
    void executeImport({
      profileId,
      source,
      id: gameId,
      name: game.name || gameName,
      from,
      replace: true,
      trigger: null,
    });
  }

  /**
   * @param {string} profileId
   * @param {HTMLButtonElement | null} trigger
   */
  function requestRetry(profileId, trigger) {
    const entry = imports[profileId];
    const profile = profileFor(profileId);
    if (!profile || !entry || entry.status === 'busy') return;
    if (importInFlight.has(profileId)) return;
    const from = entry.from || null;
    const current = gameFor(profileId, entry.source, entry.id);
    const game =
      current || {
        source: entry.source,
        id: entry.id,
        name: entry.name,
        in_profile: false,
        pc_has_data: entry.source === 'steam',
      };
    if (game.source === 'local' && !from) return;
    if (game.in_profile === true) {
      askReplace(profile, game, from, trigger);
      return;
    }
    void executeImport({
      profileId,
      source: entry.source,
      id: entry.id,
      name: game.name || entry.name,
      from,
      replace: false,
      trigger,
    });
  }

  /**
   * @param {{ profileId: string, source: string, id: string, name: string, from: string | null, replace: boolean, trigger: HTMLButtonElement | null }} input
   */
  async function executeImport({ profileId, source, id, name, from, replace, trigger }) {
    if (!alive) return;
    const profile = profileFor(profileId);
    if (!profile) return;
    if (importInFlight.has(profileId) || imports[profileId]?.status === 'busy') return;
    const epoch = profileEpochs.get(profileId) || 0;
    importInFlight.add(profileId);
    const startedAt = Date.now();
    const fromPath = typeof from === 'string' && from ? from : null;
    const button = trigger && trigger.isConnected ? trigger : null;
    const hadFocus = Boolean(button && document.activeElement === button);
    imports = {
      ...imports,
      [profileId]: {
        status: 'busy',
        source,
        id,
        name,
        from: fromPath,
        startedAt,
        error: null,
        result: null,
      },
    };
    now = startedAt;
    announce(`Importando partidas de ${name}…`);
    const operation = {
      op: 'import_saves',
      profile: profileId,
      source,
      id,
      replace: replace === true,
    };
    if (source === 'local' && fromPath) operation.from = fromPath;

    let result;
    try {
      result = await bridge.request(operation);
    } catch (err) {
      importInFlight.delete(profileId);
      if (!alive) return;
      if (!sameProfile(profileId, epoch)) {
        dropImport(profileId);
        return;
      }
      const error = normalizeError(err);
      if (isConnectionLoss(error.code)) {
        imports = {
          ...imports,
          [profileId]: {
            status: 'unknown',
            source,
            id,
            name,
            from: fromPath,
            startedAt,
            error,
            result: null,
          },
        };
        announce(`Resultado desconocido al importar ${name}`);
        refreshSaves(profileId);
        await restoreActionFocus(button, hadFocus);
        return;
      }
      imports = {
        ...imports,
        [profileId]: {
          status: 'error',
          source,
          id,
          name,
          from: fromPath,
          startedAt,
          error,
          result: null,
        },
      };
      const content = importErrorMessage(error);
      announce(`${content.title}: ${content.body}`);
      if (error.code === 'profile_not_found' && store) void store.refresh('profiles');
      refreshSaves(profileId);
      await restoreActionFocus(button, hadFocus);
      return;
    }
    importInFlight.delete(profileId);
    if (!alive) return;
    if (!sameProfile(profileId, epoch)) {
      dropImport(profileId);
      return;
    }
    const imported =
      result &&
      typeof result === 'object' &&
      result.imported &&
      typeof result.imported === 'object'
        ? result.imported
        : null;
    imports = {
      ...imports,
      [profileId]: {
        status: 'done',
        source,
        id,
        name,
        from: fromPath,
        startedAt,
        error: null,
        result: imported,
      },
    };
    const profileName = profileFor(profileId)?.name || profile.name || profileId;
    announce(`Partidas de ${name} importadas al perfil de ${profileName}`);
    refreshSaves(profileId);
    await restoreActionFocus(button, hadFocus);
  }
</script>

<div class="page">
  <div class="page-head">
    <div>
      <div class="kicker">Perfiles</div>
      <h1>Partidas y cuentas de cada persona</h1>
      <p class="lede">
        Cada perfil guarda sus cuentas, partidas y configuración por separado. Abre uno para
        importar las partidas que ya tienes en el PC.
      </p>
    </div>
    <button type="button" class="btn primary" aria-expanded={createOpen} onclick={toggleCreate}>
      + Nuevo perfil
    </button>
  </div>

  {#if createOpen}
    <NewProfileForm onCreate={createProfile} onCancel={() => (createOpen = false)} />
  {/if}

  {#if profiles.length === 0}
    <div class="empty-card">
      <div class="kicker">Sin perfiles</div>
      <h2>Todavía no hay perfiles</h2>
      <p>
        Un perfil guarda las cuentas de Steam y las partidas de una persona o de un grupo. Crea el
        primero para empezar a importar partidas del PC.
      </p>
      {#if !createOpen}
        <div class="btn-row empty-actions">
          <button type="button" class="btn primary" onclick={() => (createOpen = true)}>
            Crear mi primer perfil
          </button>
        </div>
      {/if}
    </div>
  {:else}
    <div class="profile-list">
      {#each profileRows as row (row.profile.id)}
        <ProfileCard
          profile={row.profile}
          stateLine={stateFor(row.profile, row.entry)}
          expanded={!createOpen && selectedProfileId === row.profile.id}
          onToggle={selectProfile}
        >
          <ProfileSaves
            profile={row.profile}
            savesState={saves[row.profile.id] ?? null}
            importEntry={row.entry}
            {now}
            onImport={(game, from, button) => requestImport(row.profile, game, from, button)}
            onRetry={(button) => requestRetry(row.profile.id, button)}
            onDismiss={() => dropImport(row.profile.id)}
            onReload={() => reloadSaves(row.profile.id)}
          />
        </ProfileCard>
      {/each}
    </div>
  {/if}
</div>
