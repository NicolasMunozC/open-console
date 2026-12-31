<script>
  import { onDestroy } from 'svelte';
  import DoctorResult from '../components/DoctorResult.svelte';
  import {
    doctorActionErrorMessage,
    doctorActionLabel,
    doctorErrorMessage,
    doctorFirewallStateLabel,
    doctorSummary,
    formatDoctorTime,
    interpretDoctorRun,
    parseDoctorActionPartial,
    parseDoctorActionResult,
  } from '../lib/doctor.js';

  let {
    bridge,
    announce = () => {},
    firewallFacts = {},
    setFirewallFact = () => {},
    clearFirewallFacts = () => {},
    retainFirewallFacts = () => {},
    nextFirewallFactSeq = () => 0,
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

  function currentFirewallListedConsoles() {
    if (!result || result.kind !== 'result' || !result.parsed) return [];
    const entry = (result.parsed.checks || []).find((item) => item.name === 'firewall_ports');
    return entry && entry.action && Array.isArray(entry.action.consoles)
      ? entry.action.consoles.filter((value) => Number.isInteger(value) && value >= 1 && value <= 8)
      : [];
  }

  /** @param {{ announceStart?: boolean }} [options] */
  async function runDoctorInternal(options = {}) {
    if (running) return;
    running = true;
    hasRun = true;
    requestSeq += 1;
    const token = requestSeq;
    result = null;
    actionStates = {};
    if (options.announceStart !== false) announce('Revisando el PC…');
    try {
      const run = await bridge.runDoctor();
      if (!alive || token !== requestSeq) return;
      const interpreted = interpretDoctorRun(run);
      const ranAt = formatDoctorTime(new Date());
      if (interpreted.kind === 'result') {
        const firewallCheck = (interpreted.parsed.checks || []).find(
          (entry) => entry.name === 'firewall_ports',
        );
        if (!firewallCheck) {
          retainFirewallFacts([]);
        } else if (firewallCheck.status !== 'skip') {
          // A newer unprivileged check knows the real state, so an older
          // privileged fact must not look current beside it.
          clearFirewallFacts();
        } else if (firewallCheck.action && Array.isArray(firewallCheck.action.consoles)) {
          retainFirewallFacts(firewallCheck.action.consoles);
        } else {
          retainFirewallFacts([]);
        }
      }
      result = { ...interpreted, ranAt };
      const effectiveSummary =
        interpreted.kind === 'result'
          ? doctorSummary(interpreted.parsed, interpreted.exitCode, firewallFacts)
          : null;
      announce(
        effectiveSummary
          ? `Revisión terminada: ${effectiveSummary.title}`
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
   * @param {{ id: string, consoles?: number[] }} action
   */
  async function runAction(entryName, action) {
    if (!alive || running || activeActionKey || !action) return;
    let safeAction = { ...action };
    if (safeAction.id === 'firewall_open') {
      // Never open a console the current doctor action does not list.
      const allowed = new Set(currentFirewallListedConsoles());
      const consoles = (Array.isArray(safeAction.consoles) ? safeAction.consoles : [])
        .filter((value) => allowed.has(value))
        .sort((a, b) => a - b);
      if (consoles.length === 0) return;
      safeAction = { ...safeAction, consoles };
    }
    actionSeq += 1;
    const token = actionSeq;
    activeActionKey = entryName;
    actionStates = {
      ...actionStates,
      [entryName]: { action: safeAction, status: 'running' },
    };
    const factSeq = nextFirewallFactSeq();
    announce(doctorActionLabel(safeAction, true));
    try {
      const raw = await bridge.runDoctorAction({ ...safeAction });
      if (!alive || token !== actionSeq) return;
      const parsed = parseDoctorActionResult(safeAction, raw);
      if (!parsed) {
        throw {
          code: 'action_failed',
          message: 'the host returned an unexpected action result',
        };
      }
      const now = Date.now();
      if (parsed.kind === 'firewall_status') {
        for (const item of parsed.consoles) {
          setFirewallFact(item.console, { state: item.state, checkedAt: now }, factSeq);
        }
        actionStates = {
          ...actionStates,
          [entryName]: { action: safeAction, status: 'ok' },
        };
        announce(
          `Firewall comprobado: ${parsed.consoles
            .map((item) => `consola ${item.console} ${doctorFirewallStateLabel(item.state)}`)
            .join(', ')}`,
        );
      } else if (parsed.kind === 'firewall_opened') {
        for (const consoleNumber of parsed.consoles) {
          setFirewallFact(consoleNumber, { state: 'open', checkedAt: now }, factSeq);
        }
        actionStates = {
          ...actionStates,
          [entryName]: { action: safeAction, status: 'ok' },
        };
        announce(
          parsed.consoles.length > 1
            ? `Firewall abierto para las consolas ${parsed.consoles.join(', ')}`
            : `Firewall abierto para la consola ${parsed.consoles[0]}`,
        );
      } else {
        actionStates = {
          ...actionStates,
          [entryName]: { action: safeAction, status: 'ok' },
        };
        announce('Acción completada; revisando el PC de nuevo');
      }
      await runDoctorInternal({ announceStart: false });
    } catch (err) {
      if (!alive || token !== actionSeq) return;
      const mapped = doctorActionErrorMessage(err);
      const partial = parseDoctorActionPartial(
        safeAction,
        err && typeof err === 'object' ? /** @type {any} */ (err).partial : null,
      );
      if (partial) {
        const now = Date.now();
        for (const item of partial.consoles) {
          setFirewallFact(item.console, { state: item.state, checkedAt: now }, factSeq);
        }
        clearFirewallFacts(partial.notChecked, factSeq);
        actionStates = {
          ...actionStates,
          [entryName]: {
            action: safeAction,
            status: 'error',
            error: mapped,
            partial: { notChecked: partial.notChecked },
          },
        };
        announce(
          `${mapped.title}: sin comprobar ${partial.notChecked
            .map((consoleNumber) => `consola ${consoleNumber}`)
            .join(', ')}`,
        );
      } else {
        const keepsFacts = [
          'action_cancelled',
          'action_not_authorized',
          'action_no_agent',
          'action_not_started',
          'action_helper_missing',
          'action_busy',
          'invalid_action',
        ].includes(mapped.code);
        if (
          entryName === 'firewall_ports' &&
          !keepsFacts &&
          Array.isArray(safeAction.consoles) &&
          safeAction.consoles.length > 0
        ) {
          // An unknown outcome (for example a timeout) must not leave the old
          // closed result looking current.
          clearFirewallFacts(safeAction.consoles, factSeq);
        }
        actionStates = {
          ...actionStates,
          [entryName]: { action: safeAction, status: 'error', error: mapped },
        };
        announce(`${mapped.title}: ${mapped.code}`);
      }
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
