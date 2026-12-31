<script>
  import { onDestroy } from 'svelte';
  import DoctorResult from '../components/DoctorResult.svelte';
  import {
    doctorActionErrorMessage,
    doctorActionKey,
    doctorActionLabel,
    doctorErrorMessage,
    doctorFirewallStateLabel,
    formatDoctorTime,
    interpretDoctorRun,
    parseDoctorActionResult,
  } from '../lib/doctor.js';

  let {
    bridge,
    announce = () => {},
    firewallFacts = {},
    setFirewallFact = () => {},
    clearFirewallFacts = () => {},
  } = $props();

  let running = $state(false);
  let hasRun = $state(false);
  let result = $state.raw(/** @type {any} */ (null));
  let actionStates = $state(/** @type {Record<string, any>} */ ({}));
  let activeActionKey = $state(/** @type {string | null} */ (null));
  let alive = true;
  let requestSeq = 0;
  let actionSeq = 0;

  onDestroy(() => {
    alive = false;
  });

  /** @param {{ announceStart?: boolean }} [options] */
  async function runDoctorInternal(options = {}) {
    if (running) return;
    running = true;
    hasRun = true;
    requestSeq += 1;
    const token = requestSeq;
    result = null;
    if (options.announceStart !== false) announce('Revisando el PC…');
    try {
      const run = await bridge.runDoctor();
      if (!alive || token !== requestSeq) return;
      const interpreted = interpretDoctorRun(run);
      const ranAt = formatDoctorTime(new Date());
      result = { ...interpreted, ranAt };
      if (interpreted.kind === 'result') {
        const firewallCheck = interpreted.summary.ordered.find(
          (entry) => entry.name === 'firewall_ports',
        );
        if (firewallCheck && firewallCheck.status !== 'skip') {
          // A newer unprivileged check knows the real state, so an older
          // privileged fact must not look current beside it.
          clearFirewallFacts();
        }
      }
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

  async function runDoctor() {
    if (running || activeActionKey) return;
    await runDoctorInternal();
  }

  /**
   * @param {string} entryName
   * @param {{ id: string, consoles?: number[], output?: string }} action
   */
  async function runAction(entryName, action) {
    if (!alive || running || activeActionKey || !action) return;
    const key = doctorActionKey(entryName, action);
    if (!key) return;
    actionSeq += 1;
    const token = actionSeq;
    activeActionKey = key;
    actionStates = { ...actionStates, [key]: { status: 'running' } };
    if (
      entryName === 'firewall_ports' &&
      Array.isArray(action.consoles) &&
      action.consoles.length > 0
    ) {
      // Clear old privileged facts before a new privileged step so a failed
      // or cancelled attempt never leaves a stale result looking current.
      clearFirewallFacts(action.consoles);
    }
    announce(doctorActionLabel(action, true));
    try {
      const raw = await bridge.runDoctorAction({ ...action });
      if (!alive || token !== actionSeq) return;
      const parsed = parseDoctorActionResult(action, raw);
      if (!parsed) {
        throw {
          code: 'action_failed',
          message: 'the host returned an unexpected action result',
        };
      }
      const now = Date.now();
      if (parsed.kind === 'firewall_status') {
        for (const item of parsed.consoles) {
          setFirewallFact(item.console, { state: item.state, checkedAt: now });
        }
        actionStates = { ...actionStates, [key]: { status: 'ok' } };
        announce(
          `Firewall comprobado: ${parsed.consoles
            .map((item) => `consola ${item.console} ${doctorFirewallStateLabel(item.state)}`)
            .join(', ')}`,
        );
      } else if (parsed.kind === 'firewall_opened') {
        for (const consoleNumber of parsed.consoles) {
          setFirewallFact(consoleNumber, { state: 'open', checkedAt: now });
        }
        actionStates = { ...actionStates, [key]: { status: 'ok' } };
        announce(
          parsed.consoles.length > 1
            ? `Firewall abierto para las consolas ${parsed.consoles.join(', ')}`
            : `Firewall abierto para la consola ${parsed.consoles[0]}`,
        );
      } else {
        actionStates = { ...actionStates, [key]: { status: 'ok' } };
        announce('Acción completada; revisando el PC de nuevo');
      }
      await runDoctorInternal({ announceStart: false });
    } catch (err) {
      if (!alive || token !== actionSeq) return;
      const mapped = doctorActionErrorMessage(err);
      actionStates = {
        ...actionStates,
        [key]: { status: 'error', error: mapped },
      };
      announce(`${mapped.title}: ${mapped.code}`);
    } finally {
      if (alive && token === actionSeq) activeActionKey = null;
    }
  }
</script>

<div class="page">
  <div class="page-head">
    <div>
      <div class="kicker">Doctor</div>
      <h1>Revisar que el PC puede con las consolas</h1>
      <p class="lede">
        Comprueba driver, CDI, mandos, red, firewall y espacio en disco. No cambia nada en el PC ni
        te pide contraseña: la revisión solo lee el estado. Las acciones con botón sí pueden pedirte
        la contraseña en la ventana del sistema para aplicar un arreglo fijo; la app nunca la
        guarda.
      </p>
    </div>
    <div class="head-actions">
      {#key hasRun}
        <button
          type="button"
          class={`btn ${hasRun ? '' : 'primary large'}`}
          data-doctor-run
          disabled={running || Boolean(activeActionKey)}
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
    <DoctorResult
      {result}
      onAnnounce={announce}
      {firewallFacts}
      {actionStates}
      actionBusy={Boolean(activeActionKey)}
      onRunAction={runAction}
    />
  {:else}
    <div class="doctor-card">
      <p class="muted small">
        La revisión tarda unos segundos y puedes hacerla cuando quieras, con consolas encendidas o
        apagadas. No cierra juegos ni toca tus partidas.
      </p>
      <p class="doctor-note">
        Los arreglos que empiezan por sudo y no tienen botón los ejecutas tú en el PC: el doctor
        solo te dice el comando exacto. Los que sí tienen botón ejecutan una acción fija y permitida
        por la app, a veces con tu contraseña a través de pkexec.
      </p>
    </div>
  {/if}
</div>
