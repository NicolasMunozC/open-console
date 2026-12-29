<script>
  import { profileInitial } from '../lib/consoleText.js';

  let { profile, stateLine, expanded = false, onToggle = () => {}, children } = $props();
</script>

<section class={`pcard${expanded ? ' open' : ''}`} data-profile-id={profile.id}>
  <button
    type="button"
    class="phead"
    aria-expanded={expanded ? 'true' : 'false'}
    aria-controls={`profile-body-${profile.id}`}
    onclick={() => onToggle(profile.id)}
  >
    <span class="avatar" aria-hidden="true">{profileInitial(profile.name)}</span>
    <span class="grow">
      <span class="pname">{profile.name}</span>
      <span class="pstate">{stateLine}</span>
    </span>
    <span class="toggle">{expanded ? 'Ocultar' : 'Ver partidas'}</span>
  </button>
  {#if expanded}
    <div class="pbody" id={`profile-body-${profile.id}`}>
      {@render children()}
    </div>
  {/if}
</section>
