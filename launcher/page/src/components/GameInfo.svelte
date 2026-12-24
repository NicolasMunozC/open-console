<script>
  import { safeImageUrl } from '../lib/images.js';

  let { game, strings } = $props();

  const logoUrl = $derived(safeImageUrl(game?.images?.logo));
  let failedLogo = $state(null);
  const usableLogo = $derived(logoUrl && failedLogo !== logoUrl ? logoUrl : null);

  const metaParts = $derived.by(() => {
    if (!game) return [];
    const parts = [];
    if (Array.isArray(game.genres)) {
      for (const genre of game.genres) {
        if (typeof genre === 'string' && genre.trim()) parts.push(genre);
      }
    }
    if (typeof game.developer === 'string' && game.developer.trim()) {
      parts.push(game.developer);
    }
    return parts;
  });
</script>

{#if game}
  <div class="ginfo">
    <div class="gtitle">
      {#if usableLogo}
        <img
          class="logo"
          src={usableLogo}
          alt={game.name}
          onerror={() => (failedLogo = logoUrl)}
        />
      {:else}
        <span class="title-text" data-clamp>{game.name}</span>
      {/if}
    </div>
    <p class="gdesc" data-clamp>{game.description ?? ''}</p>
    <div class="gmeta">
      {#if game.source}<span class="src" title={strings.games.sourceLabel}>{game.source}</span>{/if}
      {#if metaParts.length > 0}
        <span class="meta-text" data-clamp>{metaParts.join(' · ')}</span>
      {/if}
    </div>
  </div>
{/if}

<style>
  .ginfo {
    flex: none;
    margin-top: var(--info-mt);
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    text-align: left;
    max-width: var(--info-max-w);
    min-width: 0;
    width: 100%;
  }
  .gtitle {
    min-height: var(--title-h);
    max-height: var(--title-max-h);
    display: flex;
    align-items: center;
    justify-content: flex-start;
    max-width: 100%;
  }
  .title-text {
    font-size: var(--fs-title);
    font-weight: 800;
    letter-spacing: var(--ls-tight-3);
    line-height: var(--title-lh);
    overflow-wrap: anywhere;
    display: -webkit-box;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    -webkit-box-orient: vertical;
    overflow: hidden;
  }
  .logo {
    max-height: var(--title-h);
    max-width: var(--logo-max-w);
    display: block;
    object-fit: contain;
  }
  .gdesc {
    margin-top: var(--desc-mt);
    min-height: var(--desc-min-h);
    max-width: var(--desc-max-w);
    font-size: var(--fs-desc);
    line-height: var(--desc-lh);
    color: var(--desc);
    font-weight: 500;
    display: -webkit-box;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    -webkit-box-orient: vertical;
    overflow: hidden;
    overflow-wrap: anywhere;
  }
  .gmeta {
    margin-top: var(--meta-mt);
    min-height: var(--meta-min-h);
    display: flex;
    align-items: center;
    gap: var(--meta-gap);
    font-size: var(--fs-meta);
    color: var(--muted);
    font-weight: 600;
    max-width: 100%;
    min-width: 0;
    overflow: hidden;
  }
  .src {
    flex: none;
    font-size: var(--fs-source);
    letter-spacing: var(--ls-source);
    text-transform: uppercase;
    color: var(--quiet);
    border: var(--source-border) solid var(--edge-soft);
    border-radius: var(--pill-radius);
    padding: var(--source-pad);
    font-weight: 700;
    max-width: var(--src-max-w);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .meta-text {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
</style>
