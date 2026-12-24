<script>
  import Avatar from './Avatar.svelte';
  import { format } from '../i18n/index.js';

  let {
    appState,
    strings,
    greeting = '',
    profileIndex = 0,
    notice = '',
    onActivate = () => {},
  } = $props();

  let clipEl = $state(null);
  let rowEl = $state(null);
  let viewportTick = $state(0);

  const profiles = $derived(appState.profiles ?? []);

  function stateText(p) {
    if (p.status === 'in_use') {
      if (p.where) return format(strings.profiles.inUse, { where: p.where });
      return strings.profiles.inUseNoWhere;
    }
    if (p.status === 'unavailable') return strings.profiles.unavailable;
    return '';
  }

  function layoutRow() {
    if (!clipEl || !rowEl) return;
    rowEl.style.transform = 'none';
    clipEl.style.justifyContent = 'center';
    void rowEl.offsetWidth;
    const clipW = clipEl.clientWidth;
    const rowW = rowEl.scrollWidth;
    if (rowW <= clipW) return;
    clipEl.style.justifyContent = 'flex-start';
    const item = rowEl.children[profileIndex];
    if (!item) return;
    const centre = item.offsetLeft + item.offsetWidth / 2;
    const shift = Math.max(0, Math.min(rowW - clipW, centre - clipW / 2));
    rowEl.style.transform = `translateX(${-shift}px)`;
  }

  $effect(() => {
    void profiles.length;
    void profileIndex;
    void viewportTick;
    layoutRow();
  });

  $effect(() => {
    if (typeof window === 'undefined') return;
    const onResize = () => {
      viewportTick += 1;
    };
    window.addEventListener('resize', onResize);
    return () => window.removeEventListener('resize', onResize);
  });
</script>

<section class="screen scr-profiles" aria-label={strings.aria.profiles} data-screen="profiles">
  <div class="p-main">
    {#if profiles.length === 0}
      <div class="p-empty" data-empty-profiles>
        <h1>{strings.profiles.emptyTitle}</h1>
        <p>{strings.profiles.emptyBody}</p>
      </div>
    {:else}
      <div class="welcome">
        <div class="greet">{greeting}</div>
        <h1>{strings.profiles.title}</h1>
      </div>
      <div class="prow-clip" bind:this={clipEl}>
        <div class="prow" bind:this={rowEl}>
          {#each profiles as p, i (p.id)}
            <button
              type="button"
              class={`pitem${i === profileIndex ? ' focused' : ''}${p.status !== 'free' ? ' locked' : ''}`}
              data-profile-id={p.id}
              aria-label={`${p.name}${p.status === 'free' ? `, ${strings.profiles.free}` : `, ${stateText(p)}`}`}
              onclick={() => onActivate(i)}
            >
              <span class="av-wrap">
                <span class="av-box">
                  <Avatar profile={p} variant="profile" />
                  {#if p.status !== 'free'}
                    <span class="lock-badge" aria-hidden="true">
                      <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round">
                        <circle cx="12" cy="12" r="9" />
                        <rect x="8.5" y="11" width="7" height="5.6" rx="1.4" fill="currentColor" stroke="none" />
                        <path d="M10 11 V9.4 A2 2 0 0 1 14 9.4 V11" />
                      </svg>
                    </span>
                  {/if}
                </span>
              </span>
              <span class="pname" data-clamp>{p.name}</span>
              {#if p.status !== 'free'}
                <span class="pstate">
                  <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.6" stroke-linecap="round" aria-hidden="true">
                    <rect x="4.5" y="10.5" width="15" height="10" rx="2.5" />
                    <path d="M8 10.5 V7.5 A4 4 0 0 1 16 7.5 V10.5" />
                  </svg>
                  <span>{stateText(p)}</span>
                </span>
              {/if}
            </button>
          {/each}
        </div>
      </div>
      <div class="pnotice" role="status" aria-live="polite">
        {#if notice}<span>{notice}</span>{/if}
      </div>
    {/if}
  </div>
</section>

<style>
  .scr-profiles {
    padding-top: var(--profiles-top-pad);
    padding-bottom: var(--profiles-bottom-pad);
  }
  .p-main {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: var(--welcome-gap);
  }
  .welcome {
    text-align: center;
  }
  .greet {
    font-size: var(--fs-welcome);
    font-weight: 500;
    color: var(--muted);
    margin-bottom: var(--greet-mb);
  }
  .welcome h1,
  .p-empty h1 {
    font-size: var(--fs-h1);
    line-height: 1.04;
    letter-spacing: var(--ls-tight-profile);
    font-weight: 800;
  }
  .p-empty {
    max-width: var(--pnotice-max-w);
    text-align: center;
    display: flex;
    flex-direction: column;
    gap: var(--center-gap);
  }
  .p-empty p {
    font-size: var(--fs-desc);
    line-height: var(--center-p-lh);
    color: var(--muted);
  }
  .prow-clip {
    position: relative;
    width: 100%;
    display: flex;
    justify-content: center;
    overflow: hidden;
    padding: var(--prow-pad-y) 0;
  }
  .prow {
    position: relative;
    display: flex;
    gap: var(--profile-gap);
    align-items: flex-start;
    flex: none;
  }
  .pitem {
    flex: none;
    width: var(--profile-w);
    display: flex;
    flex-direction: column;
    align-items: center;
    text-align: center;
  }
  .pitem.focused {
    width: var(--profile-focused-w);
  }
  .av-wrap {
    height: var(--av-wrap-h);
    width: 100%;
    flex: none;
    display: flex;
    align-items: center;
    justify-content: center;
  }
  .av-box {
    position: relative;
    width: var(--avatar-size);
    height: var(--avatar-size);
    border-radius: 50%;
  }
  .pitem.focused .av-box {
    width: var(--avatar-focused);
    height: var(--avatar-focused);
    box-shadow: 0 0 0 var(--profile-ring) var(--bg), 0 0 0 var(--profile-ring-offset) var(--focus);
  }
  .pitem.locked :global(.avatar img),
  .pitem.locked :global(.avatar.initial) {
    opacity: 0.4;
  }
  .lock-badge {
    position: absolute;
    right: var(--lock-offset);
    bottom: var(--lock-offset);
    width: var(--lock-badge);
    height: var(--lock-badge);
    border-radius: 50%;
    background: var(--lock-badge-bg);
    color: var(--danger);
    display: flex;
    align-items: center;
    justify-content: center;
  }
  .lock-badge svg {
    width: var(--lock-icon);
    height: var(--lock-icon);
  }
  .pname {
    margin-top: var(--pname-mt);
    max-width: 100%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: var(--fs-profile);
    font-weight: 700;
    line-height: 1.1;
    color: var(--profile-name);
  }
  .pitem.focused .pname {
    color: var(--profile-name-focused);
  }
  .pitem.locked .pname {
    color: var(--profile-name-locked);
  }
  .pstate {
    margin-top: var(--pstate-mt);
    max-width: 100%;
    display: flex;
    align-items: center;
    justify-content: center;
    gap: var(--pstate-gap);
    font-size: var(--fs-state);
    line-height: 1.2;
    font-weight: 600;
    color: var(--danger);
  }
  .pstate svg {
    width: var(--lock-icon);
    height: var(--lock-icon);
    flex: none;
  }
  .pstate span {
    min-width: 0;
    text-align: center;
    overflow-wrap: anywhere;
  }
  .pnotice {
    min-height: var(--pnotice-h);
    flex: none;
    display: flex;
    align-items: center;
    justify-content: center;
    width: 100%;
  }
  .pnotice span {
    background: var(--surface-2);
    border: var(--btn-border) solid var(--edge);
    border-radius: var(--pnotice-radius);
    padding: var(--pnotice-pad);
    font-size: var(--fs-notice);
    font-weight: 600;
    max-width: var(--pnotice-max-w);
    text-align: center;
    line-height: var(--lh-body);
  }
</style>
