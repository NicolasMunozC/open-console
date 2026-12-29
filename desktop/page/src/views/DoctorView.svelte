<script>
  import { onDestroy } from 'svelte';
  import DoctorResult from '../components/DoctorResult.svelte';
  import {
    doctorErrorMessage,
    formatDoctorTime,
    interpretDoctorRun,
  } from '../lib/doctor.js';

  let { bridge, announce = () => {} } = $props();

  let running = $state(false);
  let hasRun = $state(false);
  let result = $state.raw(/** @type {any} */ (null));
  let alive = true;
  let requestSeq = 0;

  onDestroy(() => {
    alive = false;
  });

  async function runDoctor() {
    if (running) return;
    running = true;
    hasRun = true;
    requestSeq += 1;
    const token = requestSeq;
    result = null;
    announce('Revisando el PC…');
    try {
      const run = await bridge.runDoctor();
      if (!alive || token !== requestSeq) return;
      const interpreted = interpretDoctorRun(run);
      const ranAt = formatDoctorTime(new Date());
      result = { ...interpreted, ranAt };
      announce(
        interpreted.kind === 'result'
          ? `Revisión terminada: ${interpreted.summary.title}`
          : interpreted.title,
      );
    } catch (err) {
      if (!alive || token !== requestSeq) return;
      const mapped = doctorErrorMessage(err);
      result = {
        kind: 'failure',
        ...mapped,
        ranAt: formatDoctorTime(new Date()),
        stderr: '',
        stderrTruncated: false,
        stdout: '',
        stdoutTruncated: false,
        exitCode: null,
        signal: null,
      };
      announce(`${mapped.title}: ${mapped.code}`);
    } finally {
      if (alive && token === requestSeq) running = false;
    }
  }
</script>

<div class="page">
  <div class="page-head">
    <div>
      <div class="kicker">Doctor</div>
      <h1>Revisar que el PC puede con las consolas</h1>
      <p class="lede">
        Comprueba driver, CDI, mandos, red, firewall y espacio en disco. Para cada problema dice qué
        está mal y qué comando lo arregla. No cambia nada en el PC ni te pide contraseña.
      </p>
    </div>
    <div class="head-actions">
      {#key hasRun}
        <button
          type="button"
          class={`btn ${hasRun ? '' : 'primary large'}`}
          data-doctor-run
          disabled={running}
          aria-busy={running ? 'true' : undefined}
          onclick={runDoctor}
        >
          {running ? 'Revisando…' : hasRun ? 'Volver a revisar' : 'Revisar el PC'}
        </button>
      {/key}
    </div>
  </div>

  {#if running}
    <div class="doctor-card">
      <div class="notice ok" role="status">
        <div>
          <div class="n-title">Revisando el PC…</div>
          <div class="n-body">
            Comprobando el driver frente a CDI, las librerías de 32 bits, los mandos, el firewall, el
            descubrimiento y el espacio en disco. Tarda unos segundos.
          </div>
        </div>
      </div>
    </div>
  {:else if result}
    <DoctorResult {result} onAnnounce={announce} />
  {:else}
    <div class="doctor-card">
      <p class="muted small">
        La revisión tarda unos segundos y puedes hacerla cuando quieras, con consolas encendidas o
        apagadas. No cierra juegos ni toca tus partidas.
      </p>
      <p class="doctor-note">
        Los arreglos que empiezan por sudo los ejecutas tú en el PC: el doctor solo te dice el
        comando exacto. La app nunca ejecuta esos comandos.
      </p>
    </div>
  {/if}
</div>
