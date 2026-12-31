<script>
  import PairingPanel from './PairingPanel.svelte';
  import { devicesErrorMessage, unpairErrorMessage } from '../lib/pairing.js';

  let {
    item,
    devicesEntry = null,
    pairingOpen = false,
    pairingState = null,
    pairingLocked = false,
    hostName = '',
    starting = false,
    unpairEntry = null,
    onOpenPair = () => {},
    onUnpair = () => {},
    onUnpairAll = () => {},
    onRetryDevices = () => {},
    onDismissUnpair = () => {},
    onSelectRequest = () => {},
    onSubmitPin = async () => {},
    onClosePair = () => {},
    onStartForPair = () => {},
  } = $props();

  const devices = $derived(Array.isArray(devicesEntry?.devices) ? devicesEntry.devices : []);
  const known = $derived(devicesEntry?.status === 'known');
  const waiting = $derived(devicesEntry?.status === 'waiting');
  const loading = $derived(devicesEntry?.status === 'loading');
  const listError = $derived(
    devicesEntry?.error ? devicesErrorMessage(devicesEntry.error, item.index) : null,
  );
  const unpairError = $derived(unpairEntry?.error ? unpairErrorMessage(unpairEntry.error) : null);
  const busy = $derived(
    unpairEntry?.busyUuid === '*' || typeof unpairEntry?.busyUuid === 'string',
  );
  const transitional = $derived(
    item.session?.state === 'starting' || item.session?.state === 'stopping',
  );
  const canPair = $derived(known && devices.length === 0);
</script>

{#if !item.running}
  <p class="small muted">
    No se sabe si esta consola tiene un dispositivo emparejado. Enciende la consola para ver qué
    dispositivo tiene emparejado.
  </p>
{:else if waiting}
  <p class="small muted" role="status" data-device-waiting>
    La consola está terminando de arrancar… Sunshine aún no responde; se volverá a consultar
    automáticamente.
  </p>
{:else if loading && !known}
  <p class="small muted" role="status">Comprobando qué dispositivo tiene emparejado…</p>
{:else if listError && !known}
  <div class="notice err card-notice" role="alert">
    <div>
      <div class="n-title">{listError.title}</div>
      <div class="n-body">{listError.body}</div>
      <div class="detail-line">Código: {listError.code}</div>
      <div class="btn-row firewall-actions">
        <button type="button" class="btn small" onclick={(event) => onRetryDevices(event.currentTarget)}>
          Reintentar
        </button>
      </div>
    </div>
  </div>
{:else if known && devices.length > 0}
  <p class="small muted">
    {devices.length === 1
      ? 'Emparejado con esta consola · solo este dispositivo puede conectarse.'
      : 'Estos dispositivos pueden conectarse a esta consola.'}
  </p>
  <ul class="device-list">
    {#each devices as device (device.uuid)}
      <li class="device-row">
        <div>
          <div class="device-name">{device.name}</div>
          <div class="small muted">
            {device.enabled ? 'Emparejado con esta consola' : 'Deshabilitado'}
          </div>
        </div>
        <button
          type="button"
          class="btn small"
          aria-label={`Desemparejar ${device.name} de ${item.name}`}
          disabled={busy || !item.running}
          aria-busy={unpairEntry?.busyUuid === device.uuid ? 'true' : undefined}
          onclick={(event) => onUnpair(device, event.currentTarget)}
        >
          {unpairEntry?.busyUuid === device.uuid ? 'Desemparejando…' : 'Desemparejar'}
        </button>
      </li>
    {/each}
  </ul>
  {#if devices.length > 1}
    <div class="btn-row device-actions">
      <button
        type="button"
        class="btn small"
        aria-label={`Desemparejar todos los dispositivos de ${item.name}`}
        disabled={busy || !item.running}
        aria-busy={unpairEntry?.busyUuid === '*' ? 'true' : undefined}
        onclick={(event) => onUnpairAll(event.currentTarget)}
      >
        {unpairEntry?.busyUuid === '*' ? 'Desemparejando…' : 'Desemparejar todos'}
      </button>
    </div>
  {/if}
  <p class="small quiet device-note">
    Para usar otro dispositivo en esta consola, desempareja el actual o crea una consola nueva.
  </p>
{:else if known}
  {#if !pairingOpen}
    <div class="card-soft">
      <p class="small muted">
        Esta consola no tiene ningún dispositivo emparejado. Empareja el dispositivo desde el que
        vas a usar Moonlight.
      </p>
      <div class="btn-row device-actions">
        <button
          type="button"
          class="btn small"
          aria-label={`Emparejar dispositivo en ${item.name}`}
          disabled={transitional || pairingLocked}
          onclick={() => onOpenPair()}
        >
          Emparejar dispositivo
        </button>
      </div>
      {#if transitional}
        <div class="small quiet device-note">Espera a que la consola termine de cambiar de estado.</div>
      {:else if pairingLocked}
        <div class="small quiet device-note">Espera a que termine el emparejamiento en curso.</div>
      {/if}
    </div>
  {/if}
{:else}
  <div class="notice card-notice" role="status">
    <div>
      <div class="n-title">Aún no se sabe si esta consola tiene un dispositivo emparejado</div>
      <div class="n-body">
        Consulta la lista de dispositivos de la consola antes de emparejar; mientras no se sepa, no
        se ofrece el PIN.
      </div>
      <div class="btn-row firewall-actions">
        <button type="button" class="btn small" onclick={(event) => onRetryDevices(event.currentTarget)}>
          Reintentar
        </button>
      </div>
    </div>
  </div>
{/if}

{#if listError && known}
  <div class="notice err card-notice" role="alert">
    <div>
      <div class="n-title">{listError.title}</div>
      <div class="n-body">{listError.body}</div>
      <div class="detail-line">Código: {listError.code}</div>
      <div class="btn-row firewall-actions">
        <button type="button" class="btn small" onclick={(event) => onRetryDevices(event.currentTarget)}>
          Reintentar
        </button>
      </div>
    </div>
  </div>
{/if}

{#if unpairError}
  <div class="notice err card-notice" role="alert">
    <div>
      <div class="n-title">{unpairError.title}</div>
      <div class="n-body">{unpairError.body}</div>
      <div class="detail-line">Código: {unpairError.code}</div>
      <div class="btn-row firewall-actions">
        <button type="button" class="btn small" onclick={() => onDismissUnpair()}>
          Entendido
        </button>
      </div>
    </div>
  </div>
{/if}

{#if pairingOpen && pairingState}
  <PairingPanel
    {item}
    pairingState={pairingState}
    {hostName}
    {starting}
    {canPair}
    {onSelectRequest}
    {onSubmitPin}
    onClose={onClosePair}
    onStart={onStartForPair}
  />
{/if}
