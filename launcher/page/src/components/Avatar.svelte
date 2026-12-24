<script>
  import { avatarColorIndex, initialOf } from '../lib/art.js';
  import { safeImageUrl } from '../lib/images.js';

  let { profile, variant = 'profile', ...rest } = $props();

  const imageUrl = $derived(safeImageUrl(profile?.image));
  let failedUrl = $state(null);
  const usable = $derived(imageUrl && failedUrl !== imageUrl ? imageUrl : null);
  const colorIndex = $derived(avatarColorIndex(profile?.id ?? ''));
  const initial = $derived(initialOf(profile?.name ?? ''));
</script>

{#if usable}
  <span
    class="avatar {variant}"
    data-avatar
    aria-hidden="true"
    style={`--av: var(--av-${colorIndex})`}
    {...rest}
  >
    <img src={usable} alt="" onerror={() => (failedUrl = imageUrl)} />
  </span>
{:else}
  <span
    class="avatar {variant} initial"
    data-avatar
    aria-hidden="true"
    style={`--av: var(--av-${colorIndex})`}
    {...rest}
  >{initial}</span>
{/if}

<style>
  .avatar {
    border-radius: 50%;
    overflow: hidden;
    display: flex;
    align-items: center;
    justify-content: center;
    background: var(--av, var(--avatar-bg));
    color: var(--avatar-ink);
    flex: none;
  }
  .avatar img {
    width: 100%;
    height: 100%;
    display: block;
    object-fit: cover;
  }
  .avatar.initial {
    font-weight: 800;
  }
  .avatar.profile {
    width: 100%;
    height: 100%;
    font-size: var(--fs-avatar);
  }
  .avatar.mini {
    width: var(--mini-size);
    height: var(--mini-size);
    font-size: var(--fs-mini);
  }
</style>
