<script>
  import { onMount } from 'svelte';

  let {
    kicker = '',
    title,
    body,
    confirmLabel = 'Sí, apagar',
    cancelLabel = 'Cancelar',
    danger = true,
    onConfirm = () => {},
    onCancel = () => {},
  } = $props();

  let dialogEl = $state(/** @type {HTMLDivElement | null} */ (null));
  let cancelButton = $state(/** @type {HTMLButtonElement | null} */ (null));

  onMount(() => {
    cancelButton?.focus();
  });

  /** @param {KeyboardEvent} event */
  function handleKeydown(event) {
    if (event.key === 'Escape') {
      event.preventDefault();
      onCancel();
      return;
    }
    if (event.key === 'Tab' && dialogEl) {
      const focusables = [
        ...dialogEl.querySelectorAll(
          'button:not([disabled]), [href], input, select, textarea, [tabindex]:not([tabindex="-1"])',
        ),
      ].filter((element) => element instanceof HTMLElement);
      if (focusables.length === 0) return;
      const first = focusables[0];
      const last = focusables[focusables.length - 1];
      if (event.shiftKey && document.activeElement === first) {
        event.preventDefault();
        last.focus();
      } else if (!event.shiftKey && document.activeElement === last) {
        event.preventDefault();
        first.focus();
      }
    }
  }

  /** @param {FocusEvent} event */
  function handleFocusIn(event) {
    if (!dialogEl) return;
    const target = event.target;
    if (target instanceof Node && dialogEl.contains(target)) return;
    if (cancelButton) cancelButton.focus();
    else dialogEl.focus();
  }
</script>

<svelte:window onkeydown={handleKeydown} onfocusin={handleFocusIn} />

<div class="overlay">
  <div
    class="dialog"
    role="dialog"
    aria-modal="true"
    aria-labelledby="confirm-dialog-title"
    aria-describedby="confirm-dialog-body"
    tabindex="-1"
    bind:this={dialogEl}
  >
    {#if kicker}
      <div class="kicker danger">{kicker}</div>
    {/if}
    <h2 id="confirm-dialog-title">{title}</h2>
    <p id="confirm-dialog-body">{body}</p>
    <div class="actions">
      <button type="button" class="btn" bind:this={cancelButton} onclick={() => onCancel()}>
        {cancelLabel}
      </button>
      <button
        type="button"
        class={danger ? 'btn danger' : 'btn primary'}
        onclick={() => onConfirm()}
      >
        {confirmLabel}
      </button>
    </div>
  </div>
</div>
