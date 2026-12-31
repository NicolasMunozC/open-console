<script>
  import DeviceSection from './DeviceSection.svelte';
  import FirewallPanel from './FirewallPanel.svelte';
  import {
    actionErrorTitle,
    affectedProfiles,
    discoveryConsoleText,
    discoveryIsWarning,
    gameDetail,
    powerHint,
    powerLabel,
    profileInitial,
    sessionStateLabel,
    sessionSummary,
  } from '../lib/consoleText.js';

  let {
    item,
    entry,
    session,
    profile,
    game,
    badge,
    transition,
    red,
    profiles = [],
    devices = null,
    pairingOpen = false,
    pairingState = null,
    pairingLocked = false,
    firewall = null,
    notice = null,
    hostName = '',
    starting = false,
    unpairEntry = null,
    restartRequired = null,
    imageOutdated = null,
    onPower = () => {},
    onRestart = () => {},
    onFirewallOpen = () => {},
    onFirewallSkip = () => {},
    onOpenPair = () => {},
    onUnpair = () => {},
    onUnpairAll = () => {},
    onRetryDevices = () => {},
    onDismissUnpair = () => {},
    onSelectRequest = () => {},
    onSubmitPin = async () => {},
    onClosePair = () => {},
    onStartForPair = () => {},
    onDismissNotice = () => {},
  } = $props();

  /** @param {MouseEvent} event */
  function handlePower(event) {
    const target = event.currentTarget;
    onPower(item, target instanceof HTMLButtonElement ? target : null);
  }
</script>

<article
  class={`ccard${item.running ? ' active' : ''}`}
  data-console-index={item.index}
  tabindex="-1"
  aria-labelledby={`console-title-${item.index}`}
>
  <div class="ccard-head">
    <div>
      <div class="kicker">Consola {item.index} · puerto {item.port}</div>
      <h2 id={`console-title-${item.index}`}>{item.name}</h2>
    </div>
    <span class="state {badge.tone}">
      <span class="dot" aria-hidden="true"></span>{badge.label}
    </span>
  </div>

  <div class="power-row">
    <button
      type="button"
      class={`btn large${item.running ? '' : ' primary'}`}
      data-power-index={item.index}
      disabled={entry.busy !== null || entry.syncing || transition}
      aria-busy={entry.busy || entry.syncing ? 'true' : undefined}
      aria-label={item.running ? `Apagar consola ${item.name}` : `Encender consola ${item.name}`}
      onclick={handlePower}
    >
      {entry.syncing ? 'Actualizando…' : powerLabel(item, entry)}
    </button>
    <span class="small muted">{powerHint(item, entry)}</span>
  </div>

  {#if restartRequired}
    <div class="notice card-notice" data-restart-required role="status">
      <div>
        <div class="n-title">La consola necesita reiniciarse</div>
        <div class="n-body">{restartRequired.body}</div>
        <div class="btn-row firewall-actions">
          <button
            type="button"
            class="btn small primary"
            data-restart-console={item.index}
            aria-label={`Reiniciar consola ${item.name}`}
            disabled={entry.busy !== null || entry.syncing || transition || pairingLocked}
            aria-busy={entry.busy === 'restart' ? 'true' : undefined}
            onclick={(event) => onRestart(item, event.currentTarget)}
          >
            Reiniciar consola
          </button>
        </div>
      </div>
    </div>
  {/if}

  {#if imageOutdated}
    <div class="notice card-notice" data-image-outdated role="status">
      <div>
        <div class="n-title">La imagen de la consola está desactualizada</div>
        <div class="n-body">{imageOutdated.body}</div>
        <div class="btn-row firewall-actions">
          <button
            type="button"
            class="btn small primary"
            data-image-restart-console={item.index}
            aria-label={`Reiniciar consola ${item.name}`}
            disabled={entry.busy !== null || entry.syncing || transition || pairingLocked}
            aria-busy={entry.busy === 'restart' ? 'true' : undefined}
            onclick={(event) => onRestart(item, event.currentTarget)}
          >
            Reiniciar consola
          </button>
        </div>
      </div>
    </div>
  {/if}

  {#if entry.error}
    <div class="notice err card-notice" role="alert">
      <div>
        <div class="n-title">{actionErrorTitle(item, entry)}</div>
        <div class="n-body">{entry.error.message}</div>
        <div class="detail-line">Código: {entry.error.code}</div>
      </div>
    </div>
  {/if}

  {#if entry.warnings.length > 0}
    <div class="notice card-notice" role="status">
      <div>
        <div class="n-title">Avisos al encender</div>
        <div class="n-body">
          <ul class="warn-list">
            {#each entry.warnings as warning}
              <li>{warning}</li>
            {/each}
          </ul>
        </div>
      </div>
    </div>
  {/if}

  {#if firewall}
    <FirewallPanel
      {item}
      entry={firewall}
      {devices}
      onOpen={(button) => onFirewallOpen(button)}
      onSkip={() => onFirewallSkip()}
    />
  {/if}

  {#if notice}
    <div class={`notice card-notice${notice.kind === 'err' ? ' err' : notice.kind === 'ok' ? ' ok' : ''}`}
      role={notice.kind === 'err' ? 'alert' : 'status'}>
      <div>
        <div class="n-title">{notice.title}</div>
        <div class="n-body">{notice.body}</div>
        {#if notice.code}
          <div class="detail-line">Código: {notice.code}</div>
        {/if}
        <div class="btn-row firewall-actions">
          <button type="button" class="btn small" onclick={() => onDismissNotice()}>
            Entendido
          </button>
        </div>
      </div>
    </div>
  {/if}

  <section class="c-sec">
    <h3>Quién juega</h3>
    <div class="who">
      {#if profile}
        <span class="avatar" aria-hidden="true">{profileInitial(profile.name)}</span>
      {/if}
      <p class="lede">{sessionSummary(item, profiles)}</p>
    </div>
    {#if session || profile || game}
      <dl class="facts">
        {#if session}
          <dt>Sesión</dt>
          <dd>{sessionStateLabel(session.state)}</dd>
        {/if}
        {#if profile}
          <dt>Perfil</dt>
          <dd>{profile.name}</dd>
        {/if}
        {#if game}
          <dt>Juego</dt>
          <dd>{game.name} · {gameDetail(game)}</dd>
        {/if}
      </dl>
    {/if}
    {#if game && game.attention}
      <p class="small muted">El juego requiere atención en la pantalla del dispositivo.</p>
    {/if}
    {#if session && Array.isArray(session.profiles) && session.profiles.length > 0}
      <p class="small muted">Perfiles afectados: {affectedProfiles(session.profiles, profiles)}</p>
    {/if}
  </section>

  <section class="c-sec">
    <h3>Dispositivo</h3>
    <DeviceSection
      {item}
      devicesEntry={devices}
      {pairingOpen}
      {pairingState}
      {pairingLocked}
      {hostName}
      {starting}
      {unpairEntry}
      {onOpenPair}
      {onUnpair}
      {onUnpairAll}
      {onRetryDevices}
      {onDismissUnpair}
      {onSelectRequest}
      {onSubmitPin}
      {onClosePair}
      {onStartForPair}
    />
  </section>

  <section class="c-sec">
    <h3>Red</h3>
    {#if red}
      <p class={discoveryIsWarning(red) ? 'small warning-text' : 'small'}>
        {discoveryConsoleText(red)}
      </p>
    {/if}
    <div class="btn-row firewall-actions">
      <button
        type="button"
        class="btn small"
        data-firewall-network
        aria-busy={firewall?.status === 'opening' ? 'true' : undefined}
        disabled={firewall?.status === 'opening'}
        onclick={(event) => onFirewallOpen(event.currentTarget)}
      >
        Si Moonlight no la encuentra, abre el firewall de esta consola
      </button>
    </div>
  </section>
</article>
