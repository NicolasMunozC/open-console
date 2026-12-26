<script>
  let {
    strings,
    screen,
    dialog = null,
    gameCount = 0,
    profileCount = 0,
    waiting = false,
    sourceWindow = false,
    openingFocus = 1,
  } = $props();
</script>

{#if dialog}
  <footer class="hints" aria-label={strings.hints.region} data-hints>
    <span class="hint">
      <span class="glyph key" aria-hidden="true">←</span>
      <span class="glyph key" aria-hidden="true">→</span>
      <span>{strings.hints.switch}</span>
    </span>
    <span class="hint">
      <span class="glyph a" aria-hidden="true">A</span>
      <span>{strings.hints.choose}</span>
    </span>
    <span class="hint">
      <span class="glyph b" aria-hidden="true">B</span>
      <span>{strings.hints.cancel}</span>
    </span>
  </footer>
{:else if screen === 'profiles'}
  {#if profileCount > 0}
    <footer class="hints" aria-label={strings.hints.region} data-hints>
      <span class="hint">
        <span class="glyph a" aria-hidden="true">A</span>
        <span>{strings.hints.choose}</span>
      </span>
      <span class="hint">
        <span class="glyph lb" aria-hidden="true">LB</span>
        <span class="glyph rb" aria-hidden="true">RB</span>
        <span>{strings.hints.move}</span>
      </span>
    </footer>
  {/if}
{:else if screen === 'games'}
  <footer class="hints" aria-label={strings.hints.region} data-hints>
    {#if gameCount > 0}
      <span class="hint">
        <span class="glyph a" aria-hidden="true">A</span>
        <span>{strings.hints.play}</span>
      </span>
    {/if}
    <span class="hint">
      <span class="glyph b" aria-hidden="true">B</span>
      <span>{strings.hints.changeProfile}</span>
    </span>
    {#if gameCount > 1}
      <span class="hint">
        <span class="glyph lb" aria-hidden="true">LB</span>
        <span class="glyph rb" aria-hidden="true">RB</span>
        <span>{strings.hints.move}</span>
      </span>
    {/if}
  </footer>
{:else if screen === 'opening_profile'}
  <footer class="hints" aria-label={strings.hints.region} data-hints></footer>
{:else if screen === 'opening_game'}
  <footer class="hints" aria-label={strings.hints.region} data-hints>
    <span class="hint">
      <span class="glyph key" aria-hidden="true">←</span>
      <span class="glyph key" aria-hidden="true">→</span>
      <span>{strings.hints.switch}</span>
    </span>
    <span class="hint">
      <span class="glyph a" aria-hidden="true">A</span>
      <span>{openingFocus === 1 ? strings.openingGame.viewSource : strings.openingGame.back}</span>
    </span>
    <span class="hint">
      <span class="glyph b" aria-hidden="true">B</span>
      <span>{strings.hints.backToGames}</span>
    </span>
  </footer>
{:else if screen === 'playing' && waiting}
  <footer class="hints" aria-label={strings.hints.region} data-hints>
    {#if sourceWindow}
      <span class="hint">
        <span class="glyph key" aria-hidden="true">←</span>
        <span class="glyph key" aria-hidden="true">→</span>
        <span>{strings.hints.switch}</span>
      </span>
    {/if}
    <span class="hint">
      <span class="glyph a" aria-hidden="true">A</span>
      <span>{strings.hints.choose}</span>
    </span>
    <span class="hint">
      <span class="glyph pill" aria-hidden="true">SELECT</span>
      <span class="glyph pill" aria-hidden="true">START</span>
      <span>{strings.hints.menuGame}</span>
    </span>
  </footer>
{:else if screen === 'playing'}
  <footer class="hints" aria-label={strings.hints.region} data-hints>
    <span class="hint">
      <span class="glyph pill" aria-hidden="true">SELECT</span>
      <span class="glyph pill" aria-hidden="true">START</span>
      <span>{strings.hints.menuGame}</span>
    </span>
  </footer>
{:else if screen === 'menu'}
  <footer class="hints" aria-label={strings.hints.region} data-hints>
    <span class="hint">
      <span class="glyph key" aria-hidden="true">↑</span>
      <span class="glyph key" aria-hidden="true">↓</span>
      <span>{strings.hints.moveVertical}</span>
    </span>
    <span class="hint">
      <span class="glyph a" aria-hidden="true">A</span>
      <span>{strings.hints.choose}</span>
    </span>
    <span class="hint">
      <span class="glyph b" aria-hidden="true">B</span>
      <span>{strings.hints.continuePlaying}</span>
    </span>
  </footer>
{:else if screen === 'error'}
  <footer class="hints" aria-label={strings.hints.region} data-hints>
    <span class="hint">
      <span class="glyph key" aria-hidden="true">←</span>
      <span class="glyph key" aria-hidden="true">→</span>
      <span>{strings.hints.switch}</span>
    </span>
    <span class="hint">
      <span class="glyph a" aria-hidden="true">A</span>
      <span>{strings.hints.choose}</span>
    </span>
    <span class="hint">
      <span class="glyph b" aria-hidden="true">B</span>
      <span>{strings.hints.otherProfile}</span>
    </span>
  </footer>
{/if}

<style>
  .hints {
    position: absolute;
    right: var(--mx);
    bottom: var(--hints-bottom);
    height: var(--hints-h);
    display: flex;
    align-items: center;
    gap: var(--hints-gap);
    font-size: var(--fs-hint);
    font-weight: 600;
    z-index: 10;
    white-space: nowrap;
  }
  .hint {
    display: flex;
    align-items: center;
    gap: var(--hint-gap);
  }
  .glyph {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: var(--glyph-size);
    height: var(--glyph-size);
    border-radius: 50%;
    font-size: var(--fs-glyph);
    font-weight: 800;
    color: var(--glyph-a-ink);
    background: var(--glyph-a-bg);
    flex: none;
  }
  .glyph.b {
    background: var(--glyph-b-bg);
    color: var(--glyph-b-ink);
  }
  .glyph.lb,
  .glyph.rb {
    width: var(--glyph-wide);
    border-radius: var(--glyph-radius);
    background: var(--glyph-key-bg);
    color: var(--glyph-key-ink);
  }
  .glyph.key {
    border-radius: var(--glyph-key-radius);
    background: var(--glyph-key-bg);
    color: var(--glyph-key-ink);
  }
  .glyph.pill {
    width: auto;
    border-radius: var(--glyph-radius);
    background: var(--glyph-key-bg);
    color: var(--glyph-key-ink);
    padding: var(--glyph-pill-pad);
    height: var(--glyph-size);
    letter-spacing: var(--ls-glyph);
  }
</style>
