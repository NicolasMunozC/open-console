<script>
  import { copyText } from '../lib/clipboard.js';
  import {
    doctorActionExplanation,
    doctorActionKey,
    doctorActionLabel,
    doctorEffectiveAction,
    doctorFirewallFactsForEntry,
    doctorFirewallStateLabel,
    doctorStatusLabel,
    formatDoctorFirewallTime,
  } from '../lib/doctor.js';

  let {
    entry,
    firewallFacts = {},
    actionStates = {},
    actionLocked = false,
    onRunAction = () => {},
    onAnnounce = () => {},
  } = $props();

  let copyState = $state(/** @type {Record<number, 'ok' | 'err' | undefined>} */ ({}));

  const badgeLabel = $derived(doctorStatusLabel(entry.status));
  const fixLabel = $derived(
    entry.status === 'skip' ? 'Comando para comprobar' : 'Arreglo o comprobación',
  );
  const commands = $derived(Array.isArray(entry.commands) ? entry.commands : []);
  const effectiveAction = $derived(doctorEffectiveAction(entry, firewallFacts));
  const actionKey = $derived(doctorActionKey(entry.name, effectiveAction));
  const baseActionKey = $derived(doctorActionKey(entry.name, entry.action || null));
  const actionState = $derived(
    (actionKey && actionStates[actionKey]) ||
      (baseActionKey && actionStates[baseActionKey]) ||
      null,
  );
  const runningAction = $derived(Boolean(actionKey && actionState?.status === 'running'));
  const actionLabel = $derived(doctorActionLabel(effectiveAction, runningAction));
  const actionExplanation = $derived(doctorActionExplanation(effectiveAction));
  const hasAction = $derived(Boolean(effectiveAction && actionLabel));
  const firewallFactsList = $derived(
    entry.name === 'firewall_ports' ? doctorFirewallFactsForEntry(entry, firewallFacts) : [],
  );
  const recheckAction = $derived.by(() => {
    if (effectiveAction?.id !== 'firewall_open' || !entry.action) return null;
    if (entry.action.id === 'firewall_check') return entry.action;
    if (
      entry.action.id === 'firewall_open' &&
      Array.isArray(entry.action.consoles) &&
      entry.action.consoles.length > 0
    ) {
      return {
        id: 'firewall_check',
        consoles: entry.action.consoles.slice().sort((a, b) => a - b),
      };
    }
    return null;
  });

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

  {#if hasAction}
    {#if firewallFactsList.length > 0}
      <div class="doctor-firewall-result" data-doctor-firewall-result>
        <div class="fix-label">Resultado con permisos de administrador:</div>
        <ul class="doctor-firewall-list">
          {#each firewallFactsList as fact (fact.console)}
            <li data-firewall-console={fact.console}>
              <span>Consola {fact.console}: {doctorFirewallStateLabel(fact.state)}</span>
              {#if fact.checkedAt !== null}
                <span class="small muted" data-firewall-time>
                  · Comprobado a las {formatDoctorFirewallTime(fact.checkedAt)}
                </span>
              {/if}
            </li>
          {/each}
        </ul>
      </div>
    {/if}

    {#if actionExplanation}
      <p class="small muted" data-doctor-action-why>{actionExplanation}</p>
    {/if}

    {#if actionState?.status === 'error' && actionState.error}
      <div class="notice err card-notice" role="alert" data-doctor-action-error>
        <div>
          <div class="n-title">{actionState.error.title}</div>
          <div class="n-body">{actionState.error.body}</div>
          <div class="detail-line">Código: {actionState.error.code}</div>
          {#if actionState.error.detail}
            <div class="detail-line">Detalle: {actionState.error.detail}</div>
          {/if}
          {#if Array.isArray(actionState.partial?.notChecked) && actionState.partial.notChecked.length > 0}
            <div class="detail-line" data-doctor-not-checked>
              Sin comprobar: {actionState.partial.notChecked
                .map((consoleNumber) => `consola ${consoleNumber}`)
                .join(', ')}.
            </div>
          {/if}
        </div>
      </div>
    {/if}

    <div class="btn-row doctor-action-row">
      <button
        type="button"
        class="btn primary"
        data-action-doctor
        data-action-id={effectiveAction.id}
        aria-busy={runningAction ? 'true' : undefined}
        disabled={actionLocked || runningAction}
        onclick={() => onRunAction(entry.name, effectiveAction)}
      >
        {actionLabel}
      </button>
      {#if recheckAction}
        <button
          type="button"
          class="btn small"
          data-action-doctor-secondary
          data-action-id="firewall_check"
          disabled={actionLocked}
          onclick={() => onRunAction(entry.name, recheckAction)}
        >
          Volver a comprobar
        </button>
      {/if}
    </div>

    <details class="doctor-command-detail">
      <summary>Ver comando en terminal</summary>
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
    </details>
  {:else}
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
  {/if}
</article>
