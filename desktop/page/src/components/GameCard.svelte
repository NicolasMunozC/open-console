<script>
  import { gameName, gameSourceLabel, gameStateLine, stateKey } from '../lib/games.js';

  let { game, expanded = false, onToggle = () => {}, children } = $props();

  const tone = $derived(
    stateKey(game) === 'ready' ? 'on' : stateKey(game) === 'pending' ? 'busy' : 'err',
  );
  const badge = $derived(
    stateKey(game) === 'ready' ? 'Listo' : stateKey(game) === 'pending' ? 'Pendiente' : 'No disponible',
  );
</script>

<section
  class={`gcard${expanded ? ' open' : ''}`}
  data-game-id={game.id}
  data-game-state={stateKey(game)}
  tabindex="-1"
>
  <button
    type="button"
    class="ghead"
    aria-expanded={expanded ? 'true' : 'false'}
    aria-controls={`game-body-${game.id}`}
    onclick={() => onToggle(game.id)}
  >
    <span class="grow">
      <span class="gname">{gameName(game)}</span>
      <span class="gsub">{gameStateLine(game)} · {gameSourceLabel(game)}</span>
    </span>
    <span class={`state ${tone}`}><span class="dot" aria-hidden="true"></span>{badge}</span>
    <span class="toggle">{expanded ? 'Ocultar' : 'Abrir'}</span>
  </button>
  {#if expanded}
    <div class="gbody" id={`game-body-${game.id}`}>
      {@render children()}
    </div>
  {/if}
</section>
