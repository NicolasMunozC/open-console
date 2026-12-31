<script>
  import DoctorCheckCard from './DoctorCheckCard.svelte';
  import { doctorSummary } from '../lib/doctor.js';

  let {
    result,
    onAnnounce = () => {},
    firewallFacts = {},
    actionStates = {},
    actionBusy = false,
    onRunAction = () => {},
  } = $props();

  const summary = $derived(
    result && result.kind === 'result'
      ? doctorSummary(result.parsed, result.exitCode, firewallFacts)
      : null,
  );
</script>

{#if result.kind === 'result' && summary}
  <div class="doctor-card" data-doctor-result>
    <div
      class={`notice ${summary.tone === 'err' ? 'err' : summary.tone === 'warn' ? 'warn' : 'ok'}`}
      role={summary.tone === 'err' ? 'alert' : 'status'}
    >
      <div>
        <div class="n-title">{summary.title}</div>
        <div class="n-body">{summary.body}</div>
      </div>
    </div>

    {#if result.stdoutTruncated || result.stderrTruncated}
      <div class="notice warn card-notice" role="status">
        <div>La salida fue demasiado larga y se recortó.</div>
      </div>
    {/if}

    {#each summary.ordered as entry, index (index)}
      <DoctorCheckCard
        {entry}
        {firewallFacts}
        {actionStates}
        actionLocked={Boolean(actionBusy)}
        onRunAction={(entryName, nextAction) => onRunAction(entryName, nextAction)}
        {onAnnounce}
      />
    {/each}

    {#if summary.unknown.length > 0}
      <section class="doctor-unknown">
        <h3>Líneas sin reconocer</h3>
        <p class="small muted">
          Estas líneas no tienen un estado o formato conocido; se muestran tal cual y no se cuentan
          como correctas.
        </p>
        {#each summary.unknown as entry, index (index)}
          <article class="doctor-raw-card">
            <div class="fix-label">
              {entry.kind === 'unknown-status'
                ? `Estado desconocido: ${entry.status}`
                : 'Línea con formato desconocido'}
            </div>
            <code class="cmd doctor-raw" data-doctor-raw>{entry.raw}</code>
          </article>
        {/each}
      </section>
    {/if}

    {#if result.stderr}
      <div class="fix-label">Mensaje de error de ocd (texto tal cual, en inglés):</div>
      <code class="cmd doctor-output" data-doctor-stderr>{result.stderr}</code>
      {#if result.stderrTruncated}
        <div class="small muted">La salida de error se recortó.</div>
      {/if}
    {/if}

    <p class="doctor-note">
      Los textos de «Encontrado» y «Arreglo» vienen tal cual de ocd, en inglés. Los botones copian
      el comando exacto que entrega ocd; si una comprobación no trae comando, solo se muestra el
      texto. La app no ejecuta esos comandos: los que empiezan por sudo los ejecutas tú en el PC.
      Cuando una tarjeta tiene un botón de acción, la app ejecuta solo esa acción fija; los
      arreglos que instalan archivos o paquetes, o que necesitan una decisión tuya, no tienen
      botón y se copian o se ejecutan en una terminal.
    </p>
    <p class="doctor-note" data-doctor-ran>Última revisión: {result.ranAt}</p>
  </div>
{:else}
  <div class="doctor-card" data-doctor-failure>
    <div class="notice err" role="alert">
      <div>
        <div class="n-title">{result.title}</div>
        <div class="n-body">{result.body}</div>
        {#if result.code}
          <div class="detail-line">Código: {result.code}</div>
        {/if}
        {#if result.detail}
          <div class="detail-line">Detalle: {result.detail}</div>
        {/if}
        {#if result.exitCode !== null}
          <div class="detail-line">Código de salida: {result.exitCode}</div>
        {/if}
        {#if result.signal !== null}
          <div class="detail-line">Señal: {result.signal}</div>
        {/if}
      </div>
    </div>

    {#if result.stderr}
      <div class="fix-label">Salida de error de ocd (texto tal cual, en inglés):</div>
      <code class="cmd doctor-output" data-doctor-stderr>{result.stderr}</code>
      {#if result.stderrTruncated}
        <div class="small muted">La salida de error se recortó.</div>
      {/if}
    {/if}
    {#if result.stdout}
      <div class="fix-label">Salida de ocd (texto tal cual, en inglés):</div>
      <code class="cmd doctor-output" data-doctor-stdout>{result.stdout}</code>
      {#if result.stdoutTruncated}
        <div class="small muted">La salida se recortó.</div>
      {/if}
    {/if}

    <p class="doctor-note" data-doctor-ran>Última revisión: {result.ranAt}</p>
  </div>
{/if}
