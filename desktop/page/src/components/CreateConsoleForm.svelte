<script>
  let {
    onCreate = async () => ({ ok: true }),
    onCancel = () => {},
    onRefresh = () => {},
    outcomePending = false,
    canRefresh = true,
  } = $props();

  let name = $state('');
  let busy = $state(false);
  let error = $state(/** @type {{ field?: string, title: string, body: string, code: string | null, detail?: string | null, unknownOutcome?: boolean } | null} */ (null));

  /** @param {Event} event */
  function onNameInput(event) {
    name = /** @type {HTMLInputElement} */ (event.currentTarget).value;
    if (error) error = null;
  }

  /** @param {SubmitEvent} event */
  async function handleSubmit(event) {
    event.preventDefault();
    if (busy) return;
    busy = true;
    error = null;
    try {
      const result = await onCreate({ name: name.trim() });
      if (result && result.ok === false) error = result.error || null;
    } finally {
      busy = false;
    }
  }
</script>

<div class="panel create-panel">
  <div class="kicker">Nueva consola</div>
  <h2>Crear una consola para un dispositivo</h2>
  <p class="lede create-lede">
    Una consola es para cualquier dispositivo con Moonlight: TV, teléfono o tableta. Cada consola
    tiene su propio dispositivo emparejado.
  </p>
  <form class="stack" onsubmit={handleSubmit} novalidate>
    <div class="field">
      <label for="console-name">Nombre de la consola</label>
      <input
        class="input"
        id="console-name"
        name="name"
        value={name}
        oninput={onNameInput}
        placeholder="Por ejemplo, TV comedor o Habitación"
        aria-describedby="console-name-hint"
        aria-invalid={error?.field === 'name' ? 'true' : undefined}
        disabled={busy}
      />
      <div class="hint" id="console-name-hint">
        Es el nombre que verás en Moonlight y cuando un perfil esté en uso en esta consola. Si lo
        dejas vacío, el servicio le pone un nombre.
      </div>
      {#if error?.field === 'name'}
        <div class="field-error" role="alert">
          <span aria-hidden="true">!</span>
          <span>
            <strong>{error.title}.</strong> {error.body}
            {#if error.detail}<span class="detail-line">Detalle del servicio: {error.detail}</span>{/if}
            {#if error.code}<span class="error-code">Código: {error.code}</span>{/if}
          </span>
        </div>
      {/if}
    </div>

    <div class="card-soft small">
      El servicio elige el primer número libre y su puerto; el puerto no cambia después.
    </div>

    {#if error && error.field !== 'name'}
      <div class="field-error form-error" role="alert">
        <span aria-hidden="true">!</span>
        <span>
          <strong>{error.title}.</strong> {error.body}
          {#if error.detail}<span class="detail-line">Detalle del servicio: {error.detail}</span>{/if}
          {#if error.code}<span class="error-code">Código: {error.code}</span>{/if}
        </span>
      </div>
    {/if}

    {#if outcomePending}
      <div class="hint" role="status">Comprobando la lista de consolas…</div>
    {/if}
    {#if error?.unknownOutcome && !canRefresh}
      <div class="hint" data-create-offline>
        Sin conexión con el servicio: la lista se actualizará cuando vuelva la conexión.
      </div>
    {/if}

    <div class="btn-row">
      <button
        type="submit"
        class="btn primary"
        disabled={busy || outcomePending}
        aria-busy={busy || outcomePending ? 'true' : undefined}
      >
        {outcomePending ? 'Comprobando la lista…' : busy ? 'Creando consola…' : 'Crear consola'}
      </button>
      {#if error?.unknownOutcome}
        <button type="button" class="btn" disabled={busy || !canRefresh} onclick={() => onRefresh()}>
          Actualizar lista
        </button>
      {/if}
      <button type="button" class="btn" disabled={busy} onclick={() => onCancel()}>Cancelar</button>
    </div>
  </form>
</div>
