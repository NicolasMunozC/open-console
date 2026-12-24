<script>
  import GenHero from './GenHero.svelte';
  import { artPaletteIndex } from '../lib/art.js';
  import { safeImageUrl } from '../lib/images.js';

  let { game } = $props();

  const wideUrl = $derived(safeImageUrl(game?.images?.wide));
  const coverUrl = $derived(safeImageUrl(game?.images?.cover));
  let failedWide = $state(null);
  let failedCover = $state(null);
  const wide = $derived(wideUrl && failedWide !== wideUrl ? wideUrl : null);
  const cover = $derived(coverUrl && failedCover !== coverUrl ? coverUrl : null);
  const palette = $derived(artPaletteIndex(game?.name ?? ''));
</script>

{#if wide}
  <img class="hero-media" src={wide} alt="" onerror={() => (failedWide = wideUrl)} />
{:else if cover}
  <div class="hero-derived hero-media palette-{palette}" data-hero-derived>
    <div class="glow"></div>
    <div class="hero-cover-large">
      <img src={cover} alt="" onerror={() => (failedCover = coverUrl)} />
    </div>
  </div>
{:else}
  <GenHero name={game?.name ?? ''} />
{/if}
