<script>
  import HeroMedia from './HeroMedia.svelte';
  import { safeImageUrl } from '../lib/images.js';

  let { game = null, visible = false } = $props();

  let layerA = $state(null);
  let layerB = $state(null);
  let active = $state(0);
  let first = true;
  let suppress = $state(false);
  let currentKey = null;

  function keyOf(g) {
    if (!g) return '';
    return [
      g.key ?? '',
      g.name ?? '',
      safeImageUrl(g.images?.wide) ?? '',
      safeImageUrl(g.images?.cover) ?? '',
    ].join('|');
  }

  $effect(() => {
    const g = game;
    const key = keyOf(g);
    if (!g || !key) {
      currentKey = null;
      layerA = null;
      layerB = null;
      active = 0;
      first = true;
      return;
    }
    if (key === currentKey) return;
    currentKey = key;
    if (first) {
      first = false;
      layerA = g;
      active = 0;
      suppress = true;
      if (typeof requestAnimationFrame === 'function') {
        requestAnimationFrame(() => {
          suppress = false;
        });
      } else {
        suppress = false;
      }
    } else {
      if (active === 0) layerB = g;
      else layerA = g;
      active = active === 0 ? 1 : 0;
    }
  });
</script>

<div class={`hero-layer${visible && active === 0 ? ' on' : ''}${suppress ? ' no-anim' : ''}`} aria-hidden="true">
  {#if layerA}<HeroMedia game={layerA} />{/if}
</div>
<div class={`hero-layer${visible && active === 1 ? ' on' : ''}${suppress ? ' no-anim' : ''}`} aria-hidden="true">
  {#if layerB}<HeroMedia game={layerB} />{/if}
</div>
<div class={`hero-fade${visible ? ' on' : ''}`} aria-hidden="true"></div>

<style>
  .hero-layer {
    position: absolute;
    left: 0;
    top: 0;
    width: 100%;
    height: var(--hero-h);
    overflow: hidden;
    opacity: 0;
    transition: opacity var(--motion-med) var(--ease-standard);
    pointer-events: none;
    z-index: 1;
  }
  .hero-layer.on {
    opacity: 1;
  }
  .hero-layer.no-anim {
    transition: none !important;
  }
  .hero-layer :global(.hero-media) {
    width: 100%;
    height: 100%;
    display: block;
    object-fit: cover;
  }
  .hero-layer :global(img.hero-media) {
    object-fit: cover;
  }
  .hero-fade {
    position: absolute;
    left: 0;
    top: 0;
    width: 100%;
    height: var(--hero-h);
    pointer-events: none;
    background: linear-gradient(
      180deg,
      var(--hero-fade-0) 0%,
      var(--hero-fade-1) 14%,
      var(--hero-fade-2) 34%,
      var(--hero-fade-3) 72%,
      var(--bg) 100%
    );
    opacity: 0;
    transition: opacity var(--motion-med) var(--ease-standard);
    z-index: 2;
  }
  .hero-fade.on {
    opacity: 1;
  }
</style>
