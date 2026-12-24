<script>
  import GenCover from './GenCover.svelte';
  import { safeImageUrl } from '../lib/images.js';

  let { game } = $props();

  const coverUrl = $derived(safeImageUrl(game?.images?.cover));
  let failedUrl = $state(null);
  const usable = $derived(coverUrl && failedUrl !== coverUrl ? coverUrl : null);
</script>

{#if usable}
  <img src={usable} alt="" onerror={() => (failedUrl = coverUrl)} />
{:else}
  <GenCover name={game?.name ?? ''} />
{/if}

<style>
  img {
    width: 100%;
    height: 100%;
    display: block;
    object-fit: cover;
  }
</style>
