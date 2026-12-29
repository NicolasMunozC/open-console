<script>
  let {
    component: Component,
    viewState,
    bridge,
    store,
    openConfirm,
    announce,
    dialogOpen,
  } = $props();
</script>

<Component
  {viewState}
  {bridge}
  {store}
  {openConfirm}
  {announce}
  {dialogOpen}
/>
