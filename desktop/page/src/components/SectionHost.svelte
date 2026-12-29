<script>
  let {
    component: Component,
    viewState,
    bridge,
    store,
    openConfirm,
    announce,
    dialogOpen,
    active = true,
  } = $props();
</script>

<Component
  {viewState}
  {bridge}
  {store}
  {openConfirm}
  {announce}
  {dialogOpen}
  {active}
/>
