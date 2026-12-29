<script>
  import { firewallErrorMessage, firewallRemedy } from '../lib/consoleAdmin.js';

  let {
    item,
    entry,
    devices = null,
    onOpen = () => {},
    onSkip = () => {},
  } = $props();

  let setupCompleted = $state(false);

  const content = $derived(entry?.error ? firewallErrorMessage(entry.error) : null);
  const remedy = $derived(firewallRemedy(item.index));
  const devicesKnown = $derived(devices?.loaded === true && !devices?.error);
  const devicesLoading = $derived(devices?.loading === true);
  const deviceList = $derived(Array.isArray(devices?.devices) ? devices.devices : []);
  const setupCompleteNow = $derived(
    entry?.status === 'open' && item.running === true && devicesKnown && deviceList.length > 0,
  );
  $effect(() => {
    if (setupCompleteNow) setupCompleted = true;
  });
  const missing = $derived.by(() => {
    if (entry?.status !== 'open') return [];
    const missingList = [];
    if (item.running !== true) missingList.push('encender la consola');
    if (devicesKnown && deviceList.length === 0) missingList.push('emparejar el dispositivo');
    return missingList;
  });
  const unknownDevices = $derived(
    entry?.status === 'open' &&
      item.running === true &&
      !devicesKnown &&
      !setupCompleted,
  );
  const hideOpenNotice = $derived(
    setupCompleted ||
      (entry?.status === 'open' && missing.length === 0 && !unknownDevices),
  );
</script>

{#if entry && !hideOpenNotice}
  <div class="card-notice">
    {#if entry.status === 'pending'}
      <div class="notice ok" role="status">
        <div>
          <div class="n-title">Consola creada en el puerto {item.port}</div>
          <div class="n-body">
            Para que Moonlight la vea en la red falta abrir el firewall del PC. Te pedirá la
            contraseña de tu usuario en la ventana del sistema; solo se abren los puertos de esta
            consola. La aplicación nunca pide ni guarda tu contraseña.
          </div>
          <div class="btn-row firewall-actions">
            <button
              type="button"
              class="btn small primary"
              data-firewall-open
              onclick={(event) => onOpen(event.currentTarget)}
            >
              Abrir el firewall
            </button>
            <button type="button" class="btn small" onclick={() => onSkip()}>Ahora no</button>
          </div>
        </div>
      </div>
    {:else if entry.status === 'opening'}
      <div class="notice ok" role="status">
        <div>
          <div class="n-title">Abriendo el firewall de {item.name}…</div>
          <div class="n-body">
            El sistema te está pidiendo la contraseña de tu usuario. Solo se abren los puertos de
            esta consola.
          </div>
          <div class="btn-row firewall-actions">
            <button type="button" class="btn small primary" disabled aria-busy="true">
              Abriendo el firewall…
            </button>
          </div>
        </div>
      </div>
    {:else if entry.status === 'open'}
      <div class="notice ok" role="status">
        <div>
          <div class="n-title">Firewall abierto para {item.name}</div>
          <div class="n-body">
            Los puertos de la consola {item.index} quedaron abiertos para tu red local.
            {#if unknownDevices}
              {#if devicesLoading}
                Comprobando si ya hay un dispositivo emparejado…
              {:else}
                No se pudo cargar la lista de dispositivos; no se puede confirmar si ya está
                emparejado.
              {/if}
            {:else if missing.length === 2}
              Ya solo faltan encender la consola y emparejar el dispositivo.
            {:else if missing[0] === 'encender la consola'}
              Ya solo falta encender la consola.
            {:else if missing[0] === 'emparejar el dispositivo'}
              Ya solo falta emparejar el dispositivo.
            {/if}
          </div>
        </div>
      </div>
    {:else}
      <div class={`notice${entry.error ? ' err' : ''}`} role={entry.error ? 'alert' : 'status'}>
        <div>
          <div class="n-title">La consola está creada, pero el firewall sigue cerrado</div>
          <div class="n-body">
            {#if content}
              {content.title}: {content.body}
            {:else}
              Elegiste no abrirlo ahora. La consola sigue creada y puedes abrirlo cuando quieras.
            {/if}
            Moonlight no la verá en la red hasta abrir sus puertos. Puedes abrirlos desde aquí con
            el botón, o con este comando en una terminal.
          </div>
          <div class="fix-label">Comando para abrir el firewall:</div>
          <code class="cmd">{remedy}</code>
          {#if content}
            <div class="detail-line">Código: {content.code}</div>
          {/if}
          <div class="btn-row firewall-actions">
            <button
              type="button"
              class="btn small primary"
              data-firewall-retry
              onclick={(event) => onOpen(event.currentTarget)}
            >
              Reintentar abrir el firewall
            </button>
          </div>
        </div>
      </div>
    {/if}
  </div>
{/if}
