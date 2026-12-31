<script>
  import {
    candidateDescription,
    copyIdMap,
    formatElapsed,
    idMap,
    importBlockNotice,
    importErrorMessage,
    importResultContent,
    importTargetText,
    localPcSourceLine,
    saveMeta,
    saveSourceLabel,
    savesListErrorMessage,
  } from '../lib/profiles.js';

  let {
    profile,
    savesState = null,
    importEntry = null,
    localPaths = idMap(),
    onLocalPathChange = () => {},
    now = Date.now(),
    onImport = () => {},
    onRetry = () => {},
    onDismiss = () => {},
    onReload = () => {},
  } = $props();

  let localErrors = $state(/** @type {Record<string, string>} */ (idMap()));
  let openFolders = $state(/** @type {Record<string, boolean>} */ (idMap()));

  const busy = $derived(importEntry?.status === 'busy');
  const block = $derived(importBlockNotice(profile));
  const importBlocked = $derived(Boolean(block));
  const importContent = $derived(
    importEntry?.status === 'error'
      ? importErrorMessage(importEntry.error, { from: importEntry.from })
      : null,
  );
  const resultContent = $derived(
    importEntry?.status === 'done' ? importResultContent(importEntry.result) : null,
  );
  const listError = $derived(
    savesState?.error ? savesListErrorMessage(savesState.error) : null,
  );
  const saveRows = $derived(
    (savesState?.games || []).map((game) => ({
      game,
      gameBusy: busy && importEntry?.source === game.source && importEntry?.id === game.id,
    })),
  );

  /** @param {any} game @param {HTMLButtonElement | null} button */
  function importSteam(game, button) {
    localErrors = idMap();
    onImport(game, null, button);
  }

  /** @param {any} game @param {string | null} from @param {HTMLButtonElement | null} button */
  function importLocalAt(game, from, button) {
    localErrors = idMap();
    onImport(game, from, button);
  }

  /** @param {any} game @param {HTMLButtonElement | null} button */
  function importFound(game, button) {
    const candidates = Array.isArray(game.pc_candidates) ? game.pc_candidates : [];
    const first = candidates.length > 0 ? candidates[0] : null;
    const from =
      first && typeof first.from === 'string' && first.from.trim() ? first.from : null;
    importLocalAt(game, from, button);
  }

  /** @param {any} game @param {HTMLButtonElement | null} button */
  function importLocal(game, button) {
    const value = (localPaths[game.id] || '').trim();
    if (!value) {
      localErrors = copyIdMap({
        ...localErrors,
        [game.id]: 'Escribe la carpeta del PC que contiene pfx.',
      });
      return;
    }
    localErrors = idMap();
    onImport(game, value, button);
  }

  /** @param {string} id */
  function toggleFolder(id) {
    openFolders = copyIdMap({ ...openFolders, [id]: !openFolders[id] });
  }

  /** @param {string} id @param {string} value */
  function setLocalPath(id, value) {
    onLocalPathChange(id, value);
    if (localErrors[id]) {
      const next = copyIdMap(localErrors);
      delete next[id];
      localErrors = next;
    }
  }
</script>

{#if block && !busy}
  <div class="notice card-notice profile-use-notice" role="status">
    <div>
      <div class="n-title">{block.title}</div>
      <div class="n-body">{block.body}</div>
    </div>
  </div>
{/if}

{#if busy}
  <div class="notice ok card-notice import-busy" role="status" aria-live="polite">
    <div>
      <div class="n-title">Importando partidas de {importEntry.name}…</div>
      <div class="n-body">
        {importTargetText(profile, { source: importEntry.source, name: importEntry.name }, importEntry.from, importEntry.fromMode)}
      </div>
      <div class="n-body">
        Puede tardar varios minutos; puedes cambiar de sección o usar las consolas mientras tanto.
        La copia no se corta al cambiar de pantalla.
      </div>
      <div class="detail-line">
        Tiempo transcurrido: {formatElapsed(now - importEntry.startedAt)}
      </div>
    </div>
  </div>
{/if}

{#if importEntry?.status === 'done' && resultContent}
  <div class="notice ok card-notice" role="status">
    <div>
      <div class="n-title">
        Partidas de {importEntry.name} importadas al perfil de {profile.name}
      </div>
      <div class="n-body">
        {resultContent.summary}
        {#if resultContent.backupText}
          {resultContent.backupText}
        {/if}
      </div>
      {#if resultContent.skipped.length > 0}
        <div class="detail-line">Entradas omitidas (no se copiaron):</div>
        <ul class="warn-list small">
          {#each resultContent.skipped as item}
            <li>{item.path} ({item.kind})</li>
          {/each}
        </ul>
      {/if}
      <div class="btn-row import-actions">
        <button type="button" class="btn small" onclick={() => onDismiss()}>Entendido</button>
      </div>
    </div>
  </div>
{/if}

{#if importEntry?.status === 'error' && importContent}
  <div class="notice err card-notice" role="alert">
    <div>
      <div class="n-title">{importContent.title}</div>
      <div class="n-body">{importContent.body}</div>
      {#if importContent.detail}
        <div class="detail-line">Detalle: {importContent.detail}</div>
      {/if}
      <div class="detail-line">Código: {importContent.code}</div>
      <div class="btn-row import-actions">
        <button
          type="button"
          class="btn small primary"
          disabled={importBlocked}
          onclick={(event) => onRetry(event.currentTarget)}
        >
          Volver a intentar
        </button>
        <button type="button" class="btn small" onclick={() => onDismiss()}>Cerrar</button>
      </div>
    </div>
  </div>
{/if}

{#if importEntry?.status === 'unknown'}
  <div class="notice card-notice" role="alert">
    <div>
      <div class="n-title">
        No se sabe si terminó la importación de {importEntry.name}
      </div>
      <div class="n-body">
        Se perdió la conexión con el servicio antes de recibir la respuesta de la importación. El
        resultado es desconocido: no se sabe si la importación llegó a empezar o si las partidas se
        copiaron. La lista de partidas del perfil se actualizará cuando el servicio vuelva a estar
        disponible.
      </div>
      {#if importEntry.error?.code}
        <div class="detail-line">Código: {importEntry.error.code}</div>
      {/if}
      <div class="btn-row import-actions">
        <button
          type="button"
          class="btn small primary"
          disabled={importBlocked}
          onclick={(event) => onRetry(event.currentTarget)}
        >
          Volver a intentar
        </button>
        <button type="button" class="btn small" onclick={() => onDismiss()}>Cerrar</button>
      </div>
    </div>
  </div>
{/if}

{#if listError}
  <div class="notice err card-notice" role="alert">
    <div>
      <div class="n-title">{listError.title}</div>
      <div class="n-body">{listError.body}</div>
      {#if listError.detail}
        <div class="detail-line">Detalle: {listError.detail}</div>
      {/if}
      <div class="detail-line">Código: {listError.code}</div>
      <div class="btn-row import-actions">
        <button type="button" class="btn small" onclick={() => onReload()}>Reintentar</button>
      </div>
    </div>
  </div>
{/if}

{#if !savesState || (savesState.loading && !savesState.loaded)}
  <p class="small muted saves-loading" role="status">Cargando partidas…</p>
{:else}
  {#if savesState.loaded && !savesState.error && savesState.games.length === 0}
    <div class="empty-saves">
      <div class="small muted">No hay partidas para este perfil.</div>
      <p class="small quiet">
        Cuando haya juegos instalados en Steam o juegos locales configurados, aparecerán aquí.
      </p>
    </div>
  {/if}

  {#if savesState.games.length > 0}
    <div class="small muted saves-heading">Partidas de este perfil</div>
    <ul class="save-list">
      {#each saveRows as row (row.game.source + ':' + row.game.id)}
        <li class="save-row">
          <div class="save-main">
            <div class="save-name">
              {row.game.name}
              <span class="src small quiet">{saveSourceLabel(row.game.source)}</span>
            </div>
            <div class="save-meta">{saveMeta(row.game)}</div>
          </div>
          <div class="save-action">
            {#if row.game.source === 'steam'}
              {#if row.game.pc_has_data === true}
                <button
                  type="button"
                  class="btn small primary"
                  disabled={busy || importBlocked}
                  aria-busy={row.gameBusy ? 'true' : undefined}
                  onclick={(event) => importSteam(row.game, event.currentTarget)}
                >
                  {row.gameBusy
                    ? 'Importando…'
                    : row.game.in_profile
                      ? 'Importar del PC (reemplaza)'
                      : 'Importar del PC'}
                </button>
              {:else}
                <span class="small quiet">Nada que importar del PC</span>
              {/if}
            {:else if typeof row.game.pc_status === 'string'}
              <div class="local-import">
                {#if row.game.pc_status === 'found'}
                  <div class="local-source small muted">
                    {localPcSourceLine(row.game, now)}
                  </div>
                  <button
                    type="button"
                    class="btn small primary"
                    disabled={busy || importBlocked}
                    aria-busy={row.gameBusy ? 'true' : undefined}
                    onclick={(event) => importFound(row.game, event.currentTarget)}
                  >
                    {row.gameBusy
                      ? 'Importando…'
                      : row.game.in_profile
                        ? 'Importar del PC (reemplaza)'
                        : 'Importar del PC'}
                  </button>
                {:else if row.game.pc_status === 'ambiguous'}
                  <div class="local-source small muted">
                    Encontramos partidas de este juego en más de un lugar del PC. Elige cuál
                    importar.
                  </div>
                  <ul class="local-sources">
                    {#each Array.isArray(row.game.pc_candidates)
                      ? row.game.pc_candidates
                      : [] as candidate, index (candidate.from || index)}
                      <li class="local-source-item">
                        <span class="small">{candidateDescription(candidate, now)}</span>
                        <button
                          type="button"
                          class="btn small primary"
                          disabled={busy || importBlocked}
                          aria-busy={row.gameBusy ? 'true' : undefined}
                          onclick={(event) =>
                            importLocalAt(row.game, candidate.from, event.currentTarget)}
                        >
                          {row.gameBusy ? 'Importando…' : 'Importar estas partidas'}
                        </button>
                      </li>
                    {/each}
                  </ul>
                {:else}
                  <div class="local-source small muted">
                    {localPcSourceLine(row.game, now)}
                  </div>
                {/if}
                <button
                  type="button"
                  class="btn small local-other-toggle"
                  disabled={busy || importBlocked}
                  aria-expanded={openFolders[row.game.id] ? 'true' : 'false'}
                  onclick={() => toggleFolder(row.game.id)}
                >
                  Usar otra carpeta
                </button>
                {#if openFolders[row.game.id]}
                  <div class="local-other">
                    <label class="sr-only" for={`local-from-${row.game.id}`}>
                      Carpeta del prefijo en el PC para {row.game.name}
                    </label>
                    <input
                      class="input input-small"
                      id={`local-from-${row.game.id}`}
                      type="text"
                      value={localPaths[row.game.id] || ''}
                      oninput={(event) => setLocalPath(row.game.id, event.currentTarget.value)}
                      placeholder="/ruta/al/prefijo/en/el/PC"
                      disabled={busy || importBlocked}
                      aria-invalid={localErrors[row.game.id] ? 'true' : undefined}
                    />
                    <button
                      type="button"
                      class="btn small primary"
                      disabled={busy || importBlocked}
                      aria-busy={row.gameBusy ? 'true' : undefined}
                      onclick={(event) => importLocal(row.game, event.currentTarget)}
                    >
                      {row.gameBusy
                        ? 'Importando…'
                        : row.game.in_profile
                          ? 'Importar desde esa carpeta (reemplaza)'
                          : 'Importar desde esa carpeta'}
                    </button>
                  </div>
                {/if}
                {#if localErrors[row.game.id]}
                  <div class="field-error" role="alert">{localErrors[row.game.id]}</div>
                {/if}
              </div>
            {:else}
              <div class="local-import">
                <label class="sr-only" for={`local-from-${row.game.id}`}>
                  Carpeta del prefijo en el PC para {row.game.name}
                </label>
                <input
                  class="input input-small"
                  id={`local-from-${row.game.id}`}
                  type="text"
                  value={localPaths[row.game.id] || ''}
                  oninput={(event) => setLocalPath(row.game.id, event.currentTarget.value)}
                  placeholder="/ruta/al/prefijo/en/el/PC"
                  disabled={busy || importBlocked}
                  aria-invalid={localErrors[row.game.id] ? 'true' : undefined}
                />
                <button
                  type="button"
                  class="btn small primary"
                  disabled={busy || importBlocked}
                  aria-busy={row.gameBusy ? 'true' : undefined}
                  onclick={(event) => importLocal(row.game, event.currentTarget)}
                >
                  {row.gameBusy
                    ? 'Importando…'
                    : row.game.in_profile
                      ? 'Importar desde carpeta (reemplaza)'
                      : 'Importar desde carpeta'}
                </button>
                {#if localErrors[row.game.id]}
                  <div class="field-error" role="alert">{localErrors[row.game.id]}</div>
                {/if}
              </div>
            {/if}
          </div>
        </li>
      {/each}
    </ul>
  {/if}
{/if}

{#if busy}
  <p class="small quiet profile-note">
    Espera a que termine la importación para lanzar otra en este perfil: queda reservado mientras
    copia. Otras secciones y consolas siguen disponibles.
  </p>
{/if}
<p class="small quiet profile-note">
  Se copian las partidas de Steam del PC (la carpeta Proton del juego) a este perfil. Si el juego
  está abierto en el PC, la copia se rechaza hasta que lo cierres. La copia del PC no se modifica
  nunca.
</p>
