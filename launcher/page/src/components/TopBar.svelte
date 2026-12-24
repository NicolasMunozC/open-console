<script>
  import Avatar from './Avatar.svelte';

  let {
    state,
    strings,
    clock = '--:--',
    cueVisible = false,
    cuePosition = '',
    cueLeft = false,
    cueRight = false,
  } = $props();

  const CHIP_SCREENS = [
    'opening_profile',
    'games',
    'opening_game',
    'playing',
    'menu',
    'closing_game',
    'closing_profile',
  ];
  const chipProfile = $derived(
    state.profile && CHIP_SCREENS.includes(state.screen) ? state.profile : null,
  );
</script>

<header class="top" data-region="top">
  <div class="top-left">
    {#if chipProfile}
      <span class="top-profile">
        <span class="top-avatar">
          <Avatar profile={chipProfile} variant="mini" data-top-avatar />
        </span>
        <span class="top-name">{chipProfile.name}</span>
      </span>
    {:else}
      <span class="console-tag">{state.console?.name || strings.console.brand}</span>
    {/if}
    {#if state.connection === 'reconnecting'}
      <span class="connection-notice" role="status" aria-live="polite" data-connection-notice>
        {strings.connection.reconnecting}
      </span>
    {/if}
  </div>
  <div class="top-right">
    {#if cueVisible}
      <div class="cue" data-cue aria-hidden="true">
        <span class={`cue-chev ${cueLeft ? 'cue-on' : 'cue-off'}`}>‹</span>
        <span class={`cue-chev ${cueRight ? 'cue-on' : 'cue-off'}`}>›</span>
        <span class="cue-pos">{cuePosition}</span>
      </div>
    {/if}
    <div class="clock">{clock}</div>
  </div>
</header>

<style>
  .top {
    position: absolute;
    left: var(--mx);
    right: var(--mx);
    top: var(--my);
    height: var(--top-h);
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--top-main-gap);
    z-index: 10;
  }
  .top-left {
    display: flex;
    align-items: center;
    gap: var(--top-gap);
    font-size: var(--fs-top);
    font-weight: 600;
    color: var(--muted);
    min-width: 0;
    flex: 1;
  }
  .top-profile {
    display: flex;
    align-items: center;
    gap: var(--top-profile-gap);
    min-width: 0;
  }
  .top-avatar {
    display: flex;
    flex: none;
    width: var(--mini-size);
    height: var(--mini-size);
  }
  .top-name,
  .console-tag {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    min-width: 0;
  }
  .console-tag {
    font-size: var(--fs-tag);
    letter-spacing: var(--ls-tag);
    text-transform: uppercase;
    color: var(--quiet);
    font-weight: 700;
  }
  .connection-notice {
    flex: none;
    font-size: var(--fs-notice);
    font-weight: 600;
    color: var(--accent);
    background: var(--surface-2);
    border: var(--btn-border) solid var(--edge);
    border-radius: var(--pill-radius);
    padding: var(--notice-pad);
    line-height: 1.25;
    white-space: nowrap;
  }
  .top-right {
    display: flex;
    align-items: center;
    gap: var(--top-right-gap);
    flex: none;
  }
  .cue {
    display: flex;
    align-items: center;
    gap: var(--notice-gap);
    font-size: var(--fs-mini);
    font-weight: 600;
    color: var(--quiet);
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
  }
  .cue-chev {
    font-size: var(--fs-clock);
    line-height: 1;
    width: var(--cue-chev-w);
    text-align: center;
  }
  .cue-on {
    color: var(--text);
  }
  .cue-off {
    color: var(--cue-off);
  }
  .clock {
    font-size: var(--fs-clock);
    font-weight: 700;
    letter-spacing: var(--ls-clock);
    font-variant-numeric: tabular-nums;
  }
</style>
