<script>
  import { isValidPin, pairingErrorMessage, sanitizePin } from '../lib/pairing.js';

  let {
    item,
    pairingState,
    hostName = '',
    starting = false,
    canPair = true,
    onSelectRequest = () => {},
    onSubmitPin = async () => {},
    onClose = () => {},
    onStart = () => {},
  } = $props();

  let pin = $state('');
  let localError = $state('');
  let inputEl = $state(/** @type {HTMLInputElement | null} */ (null));
  let lastSelectedId = null;
  let lastSelected = $state(/** @type {any} */ (null));

  const requests = $derived(Array.isArray(pairingState?.requests) ? pairingState.requests : []);
  const unreadableRequests = $derived(
    Number.isInteger(pairingState?.unreadableRequests) && pairingState.unreadableRequests > 0
      ? pairingState.unreadableRequests
      : 0,
  );
  const selected = $derived(
    requests.find((request) => request && request.id === pairingState?.selectedId) ?? null,
  );
  const submitting = $derived(pairingState?.submitting === true);
  const shownSelected = $derived(selected ?? (submitting ? lastSelected : null));
  const content = $derived(
    pairingState?.error
      ? pairingErrorMessage(pairingState.error, pairingState.error.outcome ?? null)
      : null,
  );
  const displayName = $derived(hostName || item.name);

  $effect(() => {
    if (selected) lastSelected = selected;
  });

  $effect(() => {
    const id = selected?.id ?? null;
    if (id !== lastSelectedId) {
      lastSelectedId = id;
      pin = '';
      localError = '';
      if (inputEl) inputEl.value = '';
    }
  });

  /** @param {Event} event */
  function onPinInput(event) {
    const element = /** @type {HTMLInputElement} */ (event.currentTarget);
    const clean = sanitizePin(element.value);
    element.value = clean;
    pin = clean;
    if (localError) localError = '';
  }

  /** @param {SubmitEvent} event */
  async function handleSubmit(event) {
    event.preventDefault();
    if (submitting || !selected) return;
    if (!isValidPin(pin)) {
      localError = 'Escribe las 4 cifras del PIN que muestra Moonlight. Solo números, sin espacios.';
      return;
    }
    const value = pin;
    localError = '';
    pin = '';
    if (inputEl) inputEl.value = '';
    await onSubmitPin(value);
  }

  /** @param {HTMLButtonElement | null} trigger */
  function start(trigger) {
    onStart(trigger);
  }
</script>

<div class="card-soft stack pair-panel" data-pairing-panel={item.index}>
  <div>
    <div class="kicker">Emparejar dispositivo</div>
    <ol class="steps-ol">
      <li>Abre Moonlight en el dispositivo.</li>
      <li>
        Elige <strong>{displayName}</strong> en la lista de PCs.
      </li>
      <li>Moonlight mostrará un PIN de 4 cifras; escríbelo aquí cuando aparezca.</li>
      <li>
        Añádela a mano si no aparece en la lista de Moonlight: escribe la dirección IP de este PC y
        el puerto {item.port}.
      </li>
    </ol>
  </div>

  {#if unreadableRequests > 0}
    <div class="field-error pair-error" role="alert">
      <span aria-hidden="true">!</span>
      <span>
        <strong>
          {unreadableRequests === 1
            ? 'Hay 1 solicitud de PIN que no se puede leer'
            : `Hay ${unreadableRequests} solicitudes de PIN que no se pueden leer`}.
        </strong>
        La aplicación no pudo leer esa solicitud y no puede usarla. Pide un PIN nuevo en el
        dispositivo o cierra el panel y vuelve a intentarlo.
      </span>
    </div>
  {/if}

  {#if !item.running}
    <div class="notice" role="status">
      <div>
        <div class="n-title">La consola está apagada</div>
        <div class="n-body">
          Enciéndela para empezar a emparejar. El emparejamiento necesita la consola encendida.
        </div>
      </div>
    </div>
    <div class="btn-row">
      <button
        type="button"
        class="btn primary"
        disabled={starting}
        aria-busy={starting ? 'true' : undefined}
        onclick={(event) => start(event.currentTarget)}
      >
        {starting ? 'Encendiendo…' : 'Encender consola'}
      </button>
      <button type="button" class="btn" onclick={() => onClose()}>Cancelar</button>
    </div>
  {:else if shownSelected}
    {#if requests.length > 1}
      <div>
        <div class="n-title">Hay varias solicitudes esperando</div>
        <p class="small muted">Elige el dispositivo que quieres emparejar.</p>
      </div>
      <ul class="pair-requests">
        {#each requests as request (request.id)}
          <li class="device-row">
            <div>
              <div class="device-name">{request.name}</div>
              {#if request.address}
                <div class="small muted">{request.address}</div>
              {/if}
            </div>
            <button
              type="button"
              class="btn small"
              aria-label={`Elegir ${request.name}`}
              aria-pressed={request.id === shownSelected.id ? 'true' : undefined}
              onclick={() => onSelectRequest(request.id)}
            >
              {request.id === shownSelected.id ? 'Elegida' : 'Elegir'}
            </button>
          </li>
        {/each}
      </ul>
    {/if}
    <p class="pair-request">
      <strong>{shownSelected.name}</strong> quiere emparejarse con {item.name}.
    </p>
    {#if canPair || submitting}
      <form class="stack pair-form" onsubmit={handleSubmit} novalidate>
        <div class="field">
          <label for={`pair-pin-${item.index}`}>PIN de 4 cifras que muestra Moonlight</label>
          <input
            class="input pin"
            id={`pair-pin-${item.index}`}
            name="pin"
            type="text"
            inputmode="numeric"
            autocomplete="off"
            maxlength="4"
            value={pin}
            bind:this={inputEl}
            oninput={onPinInput}
            aria-invalid={localError || content ? 'true' : undefined}
            aria-describedby={`pair-pin-hint-${item.index}`}
            disabled={submitting}
          />
          <div class="hint" id={`pair-pin-hint-${item.index}`}>
            Solo los números que salen en la pantalla del dispositivo. Moonlight cambia el PIN cada
            vez que lo pides.
          </div>
          {#if localError}
            <div class="field-error" role="alert">{localError}</div>
          {/if}
          {#if content}
            <div class="field-error pair-error" role="alert">
              <span aria-hidden="true">!</span>
              <span>
                <strong>{content.title}.</strong> {content.body}
                <span class="error-code">Código: {content.code}</span>
              </span>
            </div>
          {/if}
        </div>
        <div class="btn-row">
          <button
            type="submit"
            class="btn primary"
            disabled={submitting}
            aria-busy={submitting ? 'true' : undefined}
          >
            {submitting ? 'Emparejando…' : 'Emparejar'}
          </button>
          <button type="button" class="btn" disabled={submitting} onclick={() => onClose()}>
            Cancelar
          </button>
        </div>
      </form>
    {:else}
      <div class="notice" role="status">
        <div>
          <div class="n-title">Comprobando el dispositivo de la consola</div>
          <div class="n-body">
            Todavía no se sabe con certeza si esta consola ya tiene un dispositivo; espera a que
            termine la consulta o cierra el panel y vuelve a intentarlo desde la tarjeta.
          </div>
        </div>
      </div>
      {#if content}
        <div class="field-error pair-error" role="alert">
          <span aria-hidden="true">!</span>
          <span>
            <strong>{content.title}.</strong> {content.body}
            <span class="error-code">Código: {content.code}</span>
          </span>
        </div>
      {/if}
      <div class="btn-row">
        <button type="button" class="btn" onclick={() => onClose()}>Cancelar</button>
      </div>
    {/if}
  {:else if requests.length > 1}
    <div>
      <div class="n-title">Hay varias solicitudes esperando</div>
      <p class="small muted">Elige el dispositivo que quieres emparejar.</p>
    </div>
    {#if content}
      <div class="field-error pair-error" role="alert">
        <span aria-hidden="true">!</span>
        <span>
          <strong>{content.title}.</strong> {content.body}
          <span class="error-code">Código: {content.code}</span>
        </span>
      </div>
    {/if}
    <ul class="pair-requests">
      {#each requests as request (request.id)}
        <li class="device-row">
          <div>
            <div class="device-name">{request.name}</div>
            {#if request.address}
              <div class="small muted">{request.address}</div>
            {/if}
          </div>
          <button
            type="button"
            class="btn small"
            aria-label={`Elegir ${request.name}`}
            onclick={() => onSelectRequest(request.id)}
          >
            Elegir
          </button>
        </li>
      {/each}
    </ul>
    <div class="btn-row">
      <button type="button" class="btn" onclick={() => onClose()}>Cancelar</button>
    </div>
  {:else}
    <div>
      <div class="pair-wait">
        <span class="state busy" aria-hidden="true"><span class="dot"></span></span>
        Esperando a que Moonlight pida un PIN…
      </div>
      <p class="small quiet pair-hint">
        En cuanto el dispositivo lo pida, aparecerá aquí. La consola tiene que seguir encendida.
      </p>
    </div>
    {#if content}
      <div class="field-error pair-error" role="alert">
        <span aria-hidden="true">!</span>
        <span>
          <strong>{content.title}.</strong> {content.body}
          <span class="error-code">Código: {content.code}</span>
        </span>
      </div>
    {/if}
    <div class="btn-row">
      <button type="button" class="btn" onclick={() => onClose()}>Cancelar</button>
    </div>
  {/if}
</div>
