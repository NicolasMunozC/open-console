<script>
  import GameCover from './GameCover.svelte';

  const RADIUS = 8;

  let {
    games = [],
    focusIndex = 0,
    onActivate = () => {},
    onCueChange = () => {},
  } = $props();

  let clipEl = $state(null);
  let rowEl = $state(null);
  let viewportTick = $state(0);

  const len = $derived(games.length);
  const windowStart = $derived.by(() => {
    if (len === 0) return 0;
    const maxStart = Math.max(0, len - (RADIUS * 2 + 1));
    return Math.max(0, Math.min(maxStart, focusIndex - RADIUS));
  });
  const windowEnd = $derived(Math.min(len, windowStart + RADIUS * 2 + 1));
  const leftCount = $derived(windowStart);
  const rightCount = $derived(Math.max(0, len - windowEnd));
  const windowItems = $derived(
    games.slice(windowStart, windowEnd).map((g, offset) => ({ g, index: windowStart + offset })),
  );
  const leftWidth = $derived(
    leftCount > 0
      ? `calc(${leftCount} * (var(--game-w) + var(--game-gap)) - var(--game-gap))`
      : null,
  );
  const rightWidth = $derived(
    rightCount > 0
      ? `calc(${rightCount} * (var(--game-w) + var(--game-gap)) - var(--game-gap))`
      : null,
  );

  function measure() {
    if (!clipEl || !rowEl) return;
    rowEl.style.transform = 'none';
    void rowEl.offsetWidth;
    const focusedEl = rowEl.querySelector('.gitem.focused');
    const padL = parseFloat(getComputedStyle(rowEl).paddingLeft) || 0;
    const desired = focusedEl ? Math.max(0, focusedEl.offsetLeft - padL) : 0;
    const rowW = rowEl.scrollWidth;
    const clipW = clipEl.clientWidth;
    const maxShift = Math.max(0, rowW - clipW);
    const shift = Math.max(0, Math.min(maxShift, desired));
    rowEl.style.transform = `translateX(${-shift}px)`;
    onCueChange({ left: shift > 1, right: shift < maxShift - 1 });
  }

  $effect(() => {
    void games;
    void focusIndex;
    void viewportTick;
    measure();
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

<div class="grow-clip" bind:this={clipEl}>
  <div class="grow" bind:this={rowEl}>
    {#if leftWidth}
      <div class="grow-spacer" style:width={leftWidth} aria-hidden="true"></div>
    {/if}
    {#each windowItems as item (item.g.key)}
      <button
        type="button"
        class={`gitem${item.index === focusIndex ? ' focused' : ''}`}
        data-game-key={item.g.key}
        aria-label={item.g.name}
        onclick={() => onActivate(item.index)}
      >
        <span class="cover">
          <GameCover game={item.g} />
        </span>
      </button>
    {/each}
    {#if rightWidth}
      <div class="grow-spacer" style:width={rightWidth} aria-hidden="true"></div>
    {/if}
  </div>
</div>

<style>
  .grow-clip {
    position: relative;
    overflow: hidden;
    margin: 0 calc(-1 * var(--row-pad-x));
    flex: none;
  }
  .grow {
    position: relative;
    display: flex;
    align-items: center;
    gap: var(--game-gap);
    padding: var(--game-pad) var(--row-pad-x);
    flex: none;
  }
  .grow-spacer {
    flex: none;
    height: 1px;
  }
  .gitem {
    flex: none;
    position: relative;
    width: var(--game-w);
    height: var(--game-h);
    display: block;
  }
  .gitem.focused {
    width: var(--game-focused-w);
    height: var(--game-focused-h);
  }
  .cover {
    width: 100%;
    height: 100%;
    border-radius: var(--cover-radius);
    overflow: hidden;
    background: var(--cover-bg);
    display: block;
  }
  .cover :global(img),
  .cover :global(.gen-cover) {
    width: 100%;
    height: 100%;
    display: block;
    object-fit: cover;
  }
  .gitem.focused .cover {
    box-shadow: 0 0 0 var(--cover-shadow-size) var(--cover-shadow-color);
    outline: var(--cover-ring) solid var(--focus);
    outline-offset: var(--cover-ring-gap);
  }
</style>
