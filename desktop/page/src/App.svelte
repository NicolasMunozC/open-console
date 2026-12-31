<script>
  import { onMount } from 'svelte';
  import * as defaultBridge from './bridge.js';
  import { createAdminStore } from './store.js';
  import ConsolesView from './views/ConsolesView.svelte';
  import ProfilesView from './views/ProfilesView.svelte';
  import GamesView from './views/GamesView.svelte';
  import DoctorView from './views/DoctorView.svelte';
  import SectionHost from './components/SectionHost.svelte';
  import ConfirmDialog from './components/ConfirmDialog.svelte';
  import { inertWhen } from './lib/inert.js';
  import './styles.css';

  let { bridge = defaultBridge } = $props();

  /**
   * @typedef {{ kicker?: string, confirmLabel?: string, cancelLabel?: string, danger?: boolean, title: (state: any) => string, body: (state: any) => string, valid: (state: any) => boolean, onConfirm?: () => void, onCancel?: () => void }} ConfirmRequest
   */

  const SECTIONS = [
    { id: 'consoles', label: 'Consolas', component: ConsolesView },
    { id: 'profiles', label: 'Perfiles', component: ProfilesView },
    { id: 'games', label: 'Juegos', component: GamesView },
    { id: 'doctor', label: 'Doctor', component: DoctorView },
  ];

  /** @type {import('./store.js').StoreState} */
  const INITIAL_STATE = {
    connection: 'connecting',
    ready: false,
    rebuild_error: null,
    version: null,
    discovery: null,
    resyncSeq: 0,
    profiles: [],
    consoles: [],
    games: [],
    stale: {},
    errors: {},
    error: null,
  };

  let viewState = $state(INITIAL_STATE);
  let adminStore = $state.raw(/** @type {ReturnType<typeof createAdminStore> | null} */ (null));
  let activeSectionId = $state(SECTIONS[0].id);
  let dialogRequest = $state.raw(/** @type {ConfirmRequest | null} */ (null));
  let announcement = $state('');
  let firewallFacts = $state(/** @type {Record<number, { state: string, checkedAt: number, seq?: number }>} */ ({}));
  let firewallFactSeqCounter = 0;
  let firewallFactFloor = 0;
  /** @type {Map<number, number>} */
  const firewallFactConsoleSeq = new Map();
  /** @type {Map<number, string>} */
  const consoleFirewallIdentities = new Map();
  let lastFirewallConnection = null;
  let lastFirewallResync = 0;
  let alive = false;

  const activeDialog = $derived.by(() => {
    if (!dialogRequest) return null;
    return dialogRequest.valid(viewState) ? dialogRequest : null;
  });

  const viewMode = $derived.by(() => {
    if (viewState.connection === 'stopped') return 'stopped';
    if (viewState.connection === 'ready') return viewState.ready ? 'ready' : 'rebuilding';
    if (viewState.connection === 'rebuilding') return 'rebuilding';
    return 'connecting';
  });

  const daemonLabel = $derived.by(() => {
    if (viewMode === 'ready') return 'Servicio en marcha';
    if (viewMode === 'stopped') return 'Servicio parado';
    if (viewMode === 'rebuilding') return 'Preparando el servicio…';
    return 'Reconectando con el servicio…';
  });

  const daemonTone = $derived(viewMode === 'ready' ? 'on' : viewMode === 'stopped' ? 'err' : 'busy');

  $effect(() => {
    if (dialogRequest && activeDialog === null) dialogRequest = null;
  });

  onMount(() => {
    alive = true;
    const store = createAdminStore({ bridge });
    adminStore = store;
    const off = store.subscribe((next) => {
      viewState = next;
      syncConsoleFirewallFacts(next.consoles || []);
    });
    return () => {
      alive = false;
      off();
      store.dispose();
      adminStore = null;
    };
  });

  /** @param {ConfirmRequest} request */
  function openConfirm(request) {
    dialogRequest = request;
  }

  function cancelDialog() {
    const current = dialogRequest;
    dialogRequest = null;
    current?.onCancel?.();
  }

  function confirmDialog() {
    const current = dialogRequest;
    if (!current) return;
    if (!current.valid(viewState)) {
      dialogRequest = null;
      return;
    }
    dialogRequest = null;
    current.onConfirm?.();
  }

  /** @param {string} message */
  function announce(message) {
    if (alive) announcement = message;
  }

  function nextFirewallFactSeq() {
    firewallFactSeqCounter += 1;
    return firewallFactSeqCounter;
  }

  /** @param {number} index */
  function invalidateFirewallFact(index) {
    const seq = nextFirewallFactSeq();
    firewallFactConsoleSeq.set(
      index,
      Math.max(firewallFactConsoleSeq.get(index) || 0, seq),
    );
    if (Object.hasOwn(firewallFacts, index)) {
      const next = { ...firewallFacts };
      delete next[index];
      firewallFacts = next;
    }
  }

  /**
   * Live console data identifies a console by index, name and port. A removed
   * index, a recreated index or a changed identity starts unknown and drops
   * any in-flight privileged reply. A removal and recreation of the same
   * index with the same name and port between two snapshots cannot be told
   * apart from an unchanged console by this data.
   * @param {any[]} consoles
   */
  function syncConsoleFirewallFacts(consoles) {
    const seen = new Set();
    for (const item of Array.isArray(consoles) ? consoles : []) {
      const index = Number(item?.index);
      if (!Number.isInteger(index) || index < 1 || index > 8) continue;
      seen.add(index);
      const identity = `${index}\u0000${item?.name ?? ''}\u0000${item?.port ?? ''}`;
      const previous = consoleFirewallIdentities.get(index);
      if (previous !== identity) {
        consoleFirewallIdentities.set(index, identity);
        invalidateFirewallFact(index);
      }
    }
    for (const index of [...consoleFirewallIdentities.keys()]) {
      if (!seen.has(index)) {
        consoleFirewallIdentities.delete(index);
        invalidateFirewallFact(index);
      }
    }
  }

  /**
   * @param {number} index
   * @param {{ state: string, checkedAt: number }} fact
   * @param {number | null} [seq]
   */
  function setFirewallFact(index, fact, seq = null) {
    const writeSeq = typeof seq === 'number' ? seq : nextFirewallFactSeq();
    const floor = Math.max(firewallFactFloor, firewallFactConsoleSeq.get(index) || 0);
    if (writeSeq < floor) return;
    firewallFactConsoleSeq.set(
      index,
      Math.max(firewallFactConsoleSeq.get(index) || 0, writeSeq),
    );
    firewallFacts = { ...firewallFacts, [index]: { ...fact, seq: writeSeq } };
  }

  /**
   * @param {number[] | null} [indices]
   * @param {number | null} [seq]
   */
  function clearFirewallFacts(indices = null, seq = null) {
    const clearSeq = typeof seq === 'number' ? seq : nextFirewallFactSeq();
    if (!Array.isArray(indices)) {
      firewallFactFloor = Math.max(firewallFactFloor, clearSeq);
      firewallFacts = {};
      return;
    }
    for (const index of indices) {
      firewallFactConsoleSeq.set(
        index,
        Math.max(firewallFactConsoleSeq.get(index) || 0, clearSeq),
      );
    }
    const next = { ...firewallFacts };
    let changed = false;
    for (const index of indices) {
      if (Object.hasOwn(next, index)) {
        delete next[index];
        changed = true;
      }
    }
    if (changed) firewallFacts = next;
  }

  /** @param {number[]} indices */
  function retainFirewallFacts(indices) {
    const pruneSeq = nextFirewallFactSeq();
    const keep = new Set(
      (Array.isArray(indices) ? indices : []).filter(
        (value) => Number.isInteger(value) && value >= 1 && value <= 8,
      ),
    );
    const next = {};
    let changed = false;
    for (const [key, fact] of Object.entries(firewallFacts)) {
      const index = Number(key);
      if (keep.has(index)) {
        next[key] = fact;
      } else {
        changed = true;
        firewallFactConsoleSeq.set(
          index,
          Math.max(firewallFactConsoleSeq.get(index) || 0, pruneSeq),
        );
      }
    }
    if (changed) firewallFacts = next;
  }

  $effect(() => {
    const connection = viewState.connection;
    const resync = viewState.resyncSeq;
    if (
      lastFirewallConnection !== null &&
      (connection !== lastFirewallConnection || resync !== lastFirewallResync)
    ) {
      clearFirewallFacts();
    }
    lastFirewallConnection = connection;
    lastFirewallResync = resync;
  });
</script>

<div class="window" data-connection={viewState.connection}>
  <header class="topbar" {@attach inertWhen(activeDialog !== null)}>
    <div class="brand">
      <span class="mark" aria-hidden="true">OC</span>
      <div>
        <div class="brand-name">Open Console</div>
        <div class="brand-sub">Administración</div>
      </div>
    </div>
    <nav class="tabs" aria-label="Secciones">
      {#each SECTIONS as section (section.id)}
        {#if SECTIONS.length > 1}
          <button
            type="button"
            class="tab"
            aria-controls={`section-${section.id}`}
            aria-current={activeSectionId === section.id ? 'page' : undefined}
            onclick={() => (activeSectionId = section.id)}
          >
            {section.label}
          </button>
        {:else}
          <span class="tab" aria-current="page">{section.label}</span>
        {/if}
      {/each}
    </nav>
    <div class="daemon" role="status" aria-live="polite">
      <span class="state {daemonTone}"><span class="dot" aria-hidden="true"></span>{daemonLabel}</span>
      {#if viewMode === 'ready' && viewState.version}
        <span class="ver">ocd {viewState.version}</span>
      {/if}
    </div>
  </header>

  <main
    class="content"
    data-connection={viewState.connection}
    {@attach inertWhen(activeDialog !== null)}
  >
    {#if adminStore}
      <div class="sections" hidden={viewMode !== 'ready' && activeSectionId !== 'doctor'}>
        {#each SECTIONS as section (section.id)}
          <div
            class="section"
            id={`section-${section.id}`}
            data-section={section.id}
            hidden={(viewMode !== 'ready' && section.id !== 'doctor') || activeSectionId !== section.id}
          >
            <SectionHost
              component={section.component}
              {viewState}
              {bridge}
              store={adminStore}
              {openConfirm}
              {announce}
              {firewallFacts}
              {setFirewallFact}
              {clearFirewallFacts}
              {retainFirewallFacts}
              {nextFirewallFactSeq}
              dialogOpen={activeDialog !== null}
              active={activeSectionId === section.id}
            />
          </div>
        {/each}
      </div>
    {/if}
    {#if activeSectionId !== 'doctor'}
      {#if viewMode === 'stopped'}
        <div class="down">
          <div class="down-card">
            <div class="kicker danger">Servicio</div>
            <h1>El servicio está parado</h1>
            <p>
              La app necesita el servicio de Open Console (ocd) para ver y encender consolas. Se
              conectará sola cuando el servicio vuelva a estar en marcha.
            </p>
            <p class="small muted">
              Puedes revisar el PC con el doctor aunque el servicio esté parado.
            </p>
            <div class="btn-row down-actions">
              <button
                type="button"
                class="btn small"
                data-go-doctor
                onclick={() => (activeSectionId = 'doctor')}
              >
                Ir al doctor
              </button>
            </div>
          </div>
        </div>
      {:else if viewMode === 'rebuilding'}
        <div class="down">
          <div class="down-card">
            <div class="kicker">Servicio</div>
            <h1>El servicio se está preparando</h1>
            <p>El servicio está reconstruyendo su estado. La app se conectará sola cuando esté listo.</p>
            {#if viewState.rebuild_error}
              <div class="notice err card-notice" role="alert">
                <div>
                  <div class="n-title">Aviso del servicio</div>
                  <div class="n-body">{viewState.rebuild_error}</div>
                </div>
              </div>
            {/if}
            <div class="btn-row down-actions">
              <button
                type="button"
                class="btn small"
                data-go-doctor
                onclick={() => (activeSectionId = 'doctor')}
              >
                Ir al doctor
              </button>
            </div>
          </div>
        </div>
      {:else if viewMode === 'connecting'}
        <div class="down">
          <div class="down-card">
            <div class="kicker">Servicio</div>
            <h1>Conectando con el servicio…</h1>
            <p>
              Esperando a que el servicio de Open Console esté disponible. Si el servicio estaba en
              marcha o se reinició, la app se reconectará sola.
            </p>
            <div class="btn-row down-actions">
              <button
                type="button"
                class="btn small"
                data-go-doctor
                onclick={() => (activeSectionId = 'doctor')}
              >
                Ir al doctor
              </button>
            </div>
          </div>
        </div>
      {/if}
    {/if}
  </main>

  <p class="sr-only" role="status" aria-live="polite" aria-atomic="true">{announcement}</p>

  {#if activeDialog}
    <ConfirmDialog
      kicker={activeDialog.kicker ?? ''}
      title={activeDialog.title(viewState)}
      body={activeDialog.body(viewState)}
      confirmLabel={activeDialog.confirmLabel ?? 'Sí, apagar'}
      cancelLabel={activeDialog.cancelLabel ?? 'Cancelar'}
      danger={activeDialog.danger ?? true}
      onCancel={cancelDialog}
      onConfirm={confirmDialog}
    />
  {/if}
</div>
