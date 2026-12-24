<script>
  import { artPaletteIndex, initialOf } from '../lib/art.js';

  let { name = '' } = $props();

  const palette = $derived(artPaletteIndex(name));
  const letter = $derived(initialOf(name));
</script>

<span class="gen-hero palette-{palette}" aria-hidden="true">
  <span class="gen-letter">{letter}</span>
</span>
