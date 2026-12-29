<script>
  import { copyText } from '../lib/clipboard.js';
  import { doctorStatusLabel } from '../lib/doctor.js';

  let { entry, onAnnounce = () => {} } = $props();

  let copied = $state(false);
  let copyFailed = $state(false);

  const badgeLabel = $derived(doctorStatusLabel(entry.status));
  const fixLabel = $derived(
    entry.status === 'skip' ? 'Comando para comprobar' : 'Arreglo o comprobación',
  );

  async function copyCommand() {
    if (!entry.fix) return;
    const ok = await copyText(entry.fix);
    copied = ok;
    copyFailed = !ok;
    onAnnounce(ok ? 'Comando copiado' : 'No se pudo copiar el comando');
  }
</script>

<article
  class={`doctor-check ${entry.status}`}
  data-doctor-check={entry.status}
  data-doctor-id={entry.name}
>
  <div class="doctor-check-head">
    <span class="doctor-badge">{badgeLabel}</span>
    <h2>{entry.title}</h2>
  </div>
  <div class="fix-label">Encontrado (texto de ocd, en inglés):</div>
  <p class="doctor-found">{entry.found}</p>
  {#if entry.fix}
    <div class="fix-label">{fixLabel} (texto de ocd, en inglés):</div>
    <div class="cmd-row">
      <code class="cmd">{entry.fix}</code>
      <button
        type="button"
        class="btn small"
        data-copy-command
        onclick={copyCommand}
      >
        {copied ? 'Copiado' : copyFailed ? 'No se pudo copiar' : 'Copiar comando'}
      </button>
    </div>
  {/if}
</article>
