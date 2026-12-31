<script>
  import {
    consoleChoices,
    consoleStateLine,
    gameName,
    profileChoices,
    testErrorMessage,
  } from '../lib/games.js';

  let {
    game,
    consoles = [],
    profiles = [],
    attempt = null,
    preparingPrefix = false,
    connected = true,
    onStart = () => {},
    onResult = () => {},
  } = $props();

  let consoleIndex = $state(null);
  let profileId = $state(null);
  let failureReason = $state('');

  const name = $derived(gameName(game));
  const choices = $derived(consoleChoices(consoles));
  const selectedConsoleChoice = $derived(
    choices.find((choice) => choice.index === consoleIndex && choice.valid) ??
      choices.find((choice) => choice.valid) ??
      choices.find((choice) => choice.index === consoleIndex) ??
      null,
  );
  const profileOptions = $derived(profileChoices(profiles, selectedConsoleChoice?.console ?? null));
  const selectedProfileChoice = $derived(
    profileOptions.find((option) => option.profile.id === profileId && option.valid) ??
      profileOptions.find((option) => option.valid) ??
      profileOptions.find((option) => option.profile.id === profileId) ??
      null,
  );

  const phase = $derived(attempt?.phase ?? 'idle');
  const active = $derived(
    attempt !== null && ['starting', 'opened', 'submitting'].includes(phase),
  );
  const submitting = $derived(phase === 'submitting');
  const displayOpened = $derived(phase === 'opened' || phase === 'submitting');
  const canStart = $derived(
    connected &&
      !active &&
      selectedConsoleChoice?.valid === true &&
      selectedProfileChoice?.valid === true,
  );
  const attemptConsole = $derived(
    attempt && Number.isInteger(attempt.consoleIndex)
      ? (Array.isArray(consoles) ? consoles : []).find(
          (item) => item && item.index === attempt.consoleIndex,
        ) ?? null
      : null,
  );
  const liveConsole = $derived(
    attempt && Number.isInteger(attempt.consoleIndex)
      ? attemptConsole
      : selectedConsoleChoice?.console ?? null,
  );
  const retryLabel = $derived(
    attempt && ['failed', 'refused', 'unknown', 'not-worked'].includes(phase)
      ? 'Probar de nuevo'
      : 'Probar una vez',
  );

  $effect(() => {
    if (!choices.some((choice) => choice.index === consoleIndex && choice.valid)) {
      const first = choices.find((choice) => choice.valid);
      if (first && consoleIndex !== first.index) consoleIndex = first.index;
    }
  });

  $effect(() => {
    if (!profileOptions.some((option) => option.profile.id === profileId && option.valid)) {
      const first = profileOptions.find((option) => option.valid);
      if (first && profileId !== first.profile.id) profileId = first.profile.id;
    }
  });

  function currentConsoleValue() {
    if (
      consoleIndex !== null &&
      choices.some((choice) => choice.index === consoleIndex && choice.valid)
    ) {
      return consoleIndex;
    }
    return choices.find((choice) => choice.valid)?.index ?? null;
  }

  function currentProfileValue() {
    if (
      profileId !== null &&
      profileOptions.some((option) => option.profile.id === profileId && option.valid)
    ) {
      return profileId;
    }
    return profileOptions.find((option) => option.valid)?.profile.id ?? null;
  }

  function start() {
    if (!canStart) return;
    const index = currentConsoleValue();
    const profile = currentProfileValue();
    if (index === null || profile === null) return;
    onStart(index, profile);
  }

  function sendResult(worked) {
    if (submitting) return;
    onResult({
      worked,
      reason: worked ? '' : failureReason.slice(0, 512),
    });
  }
</script>

<div class="game-test-panel" data-test-panel={phase}>
  <h3 class="game-sec-title">Probar una vez</h3>
  <p class="small muted">
    La prueba abrirá {name} una vez en la consola elegida. Ten un dispositivo con Moonlight mirando
    esa consola para ver si arranca. Se rechaza si ya hay un juego abierto en la consola o si el
    perfil está en uso en otra consola; no cierra nada.
  </p>

  {#if phase === 'starting'}
    <div class="notice card-notice" role="status" data-attempt="starting">
      <div>
        <div class="n-title">
          {preparingPrefix ? `Preparando el prefijo de ${name}…` : `Iniciando prueba de ${name}…`}
        </div>
        <div class="n-body">
          {#if preparingPrefix}
            Es la primera vez que {name} se abre en este perfil: se está copiando su prefijo del PC sin
            el juego ni tus partidas, y puede tardar un poco más. No apagues la consola.
          {:else}
            Se está abriendo {name} una vez en {attempt?.consoleName || 'la consola elegida'}. Puede
            tardar hasta un minuto; no apagues la consola.
          {/if}
        </div>
      </div>
    </div>
  {:else if displayOpened}
    <div class="notice card-notice" role="status" data-attempt="opened">
      <div>
        {#if attempt?.external}
          <div class="n-title">Prueba en marcha de {name}</div>
          <div class="n-body">
            {#if attempt?.consoleName}
              El servicio informa de que {name} está abierto en {attempt.consoleName}. Se lanzó
              fuera de esta ventana; ¿funcionó?
            {:else}
              El servicio informa de una prueba lanzada para {name}. ¿Funcionó?
            {/if}
          </div>
        {:else}
          <div class="n-title">Se abrió {name} en {attempt?.consoleName || 'la consola elegida'}</div>
          <div class="n-body">
            ¿Funcionó? Míralo en el dispositivo que está viendo esa consola. Si dices que sí, el
            juego queda listo para todas las consolas; si dices que no, sigue pendiente con el
            motivo.
          </div>
        {/if}
        <div class="field game-test-reason">
          <label for={`test-reason-${game?.id || 'game'}`}>Motivo si no funcionó (opcional)</label>
          <input
            class="input input-small"
            maxlength="512"
            id={`test-reason-${game?.id || 'game'}`}
            value={failureReason}
            oninput={(event) => (failureReason = event.currentTarget.value)}
            disabled={submitting}
          />
        </div>
        <div class="btn-row">
          <button
            type="button"
            class="btn small primary"
            disabled={submitting}
            aria-busy={submitting ? 'true' : undefined}
            onclick={() => sendResult(true)}
          >
            {submitting ? 'Enviando resultado…' : 'Sí, funciona'}
          </button>
          <button
            type="button"
            class="btn small"
            disabled={submitting}
            onclick={() => sendResult(false)}
          >
            No
          </button>
        </div>
      </div>
    </div>
  {:else if phase === 'failed' || phase === 'refused' || phase === 'unknown' || phase === 'not-worked'}
    <div class="notice err card-notice" role="alert" data-attempt={phase}>
      <div>
        <div class="n-title">{attempt?.content?.title || 'La prueba no salió bien'}</div>
        <div class="n-body">{attempt?.content?.body || ''}</div>
        {#if attempt?.content?.detail}
          <div class="detail-line">Detalle: {attempt.content.detail}</div>
        {/if}
        {#if attempt?.content?.code}
          <div class="detail-line">Código: {attempt.content.code}</div>
        {/if}
      </div>
    </div>
  {:else if phase === 'approved'}
    <div class="notice ok card-notice" role="status" data-attempt="approved">
      <div>
        <div class="n-title">{attempt?.content?.title || `La prueba de ${name} funcionó`}</div>
        <div class="n-body">{attempt?.content?.body || 'El juego quedó listo para todas las consolas.'}</div>
      </div>
    </div>
  {/if}

  {#if Number.isInteger(attempt?.consoleIndex) || selectedConsoleChoice?.valid}
    <div class="detail-line" data-console-state>
      Estado de la consola: {consoleStateLine(liveConsole)}
    </div>
  {/if}

  {#if !active}
    <div class="game-test-fields">
      <div class="field">
        <label for={`test-console-${game?.id || 'game'}`}>Consola para la prueba</label>
        <select
          class="input input-small"
          id={`test-console-${game?.id || 'game'}`}
          value={consoleIndex === null ? '' : String(consoleIndex)}
          onchange={(event) => {
            const value = event.currentTarget.value;
            consoleIndex = value === '' ? null : Number(value);
          }}
        >
          {#if choices.length === 0}
            <option value="" disabled>No hay consolas configuradas</option>
          {/if}
          {#each choices as choice (choice.index)}
            <option value={String(choice.index)} disabled={!choice.valid}>
              {choice.index} · {choice.name}{choice.valid ? '' : ` (${choice.reason})`}
            </option>
          {/each}
        </select>
        {#if !choices.some((choice) => choice.valid)}
          <div class="hint">No hay ninguna consola encendida y libre para probar.</div>
        {/if}
      </div>
      <div class="field">
        <label for={`test-profile-${game?.id || 'game'}`}>Perfil para la prueba</label>
        <select
          class="input input-small"
          id={`test-profile-${game?.id || 'game'}`}
          value={profileId === null ? '' : profileId}
          onchange={(event) => {
            const value = event.currentTarget.value;
            profileId = value === '' ? null : value;
          }}
        >
          {#if profileOptions.length === 0}
            <option value="" disabled>No hay perfiles configurados</option>
          {/if}
          {#each profileOptions as option (option.profile.id)}
            <option value={option.profile.id} disabled={!option.valid}>
              {option.name}{option.valid ? '' : ` (${option.reason})`}
            </option>
          {/each}
        </select>
        {#if !profileOptions.some((option) => option.valid)}
          <div class="hint">No hay ningún perfil libre para esta consola.</div>
        {/if}
      </div>
      <div class="btn-row">
        <button
          type="button"
          class="btn small primary"
          disabled={!canStart}
          onclick={start}
        >
          {retryLabel}
        </button>
      </div>
      {#if !connected}
        <div class="hint" data-test-disconnected>No se puede probar: no hay conexión con el servicio.</div>
      {/if}
    </div>
  {/if}
</div>
