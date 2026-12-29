<script>
  import { copyText } from '../lib/clipboard.js';
  import { doctorStatusLabel } from '../lib/doctor.js';

  let { entry, onAnnounce = () => {} } = $props();

  let copyState = $state(/** @type {Record<number, 'ok' | 'err' | undefined>} */ ({}));

  const badgeLabel = $derived(doctorStatusLabel(entry.status));
  const fixLabel = $derived(
    entry.status === 'skip' ? 'Comando para comprobar' : 'Arreglo o comprobación',
  );
  const commands = $derived(Array.isArray(entry.commands) ? entry.commands : []);

  /** @param {string} command @param {number} index */
  async function copyCommand(command, index) {
    if (typeof command !== 'string' || !command) return;
    const ok = await copyText(command);
    copyState = { ...copyState, [index]: ok ? 'ok' : 'err' };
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
    <p class="doctor-fix" data-doctor-fix>{entry.fix}</p>
  {/if}
  {#each commands as command, index (index)}
    <div class="cmd-row" data-doctor-command={index}>
      <code class="cmd">{command}</code>
      <button
        type="button"
        class="btn small"
        data-copy-command
        onclick={() => copyCommand(command, index)}
      >
        {copyState[index] === 'ok'
          ? 'Copiado'
          : copyState[index] === 'err'
            ? 'No se pudo copiar'
            : 'Copiar comando'}
      </button>
    </div>
  {/each}
</article>
