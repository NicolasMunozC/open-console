<script>
  import { onMount } from 'svelte';
  import * as defaultBridge from './bridge.js';
  import { createAdminStore } from './store.js';

  let { bridge = defaultBridge } = $props();

  const LABELS = {
    connecting: 'Connecting',
    ready: 'Connected',
    rebuilding: 'Rebuilding',
    stopped: 'Daemon stopped',
  };

  /** @type {import('./store.js').StoreState} */
  const INITIAL_STATE = {
    connection: 'connecting',
    ready: false,
    rebuild_error: null,
    profiles: [],
    consoles: [],
    games: [],
    stale: {},
    errors: {},
    error: null,
  };

  let state = $state(INITIAL_STATE);

  onMount(() => {
    const store = createAdminStore({ bridge });
    const off = store.subscribe((next) => {
      state = next;
    });
    return () => {
      off();
      store.dispose();
    };
  });
</script>

<main data-connection={state.connection}>
  <h1>Open Console</h1>
  <p role="status" data-connection-label>{LABELS[state.connection] ?? state.connection}</p>
  {#if state.connection === 'rebuilding' && state.rebuild_error}
    <p data-rebuild-error>{state.rebuild_error}</p>
  {/if}
</main>
