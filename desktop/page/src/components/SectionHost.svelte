<script>
  let {
    component: Component,
    viewState,
    bridge,
    store,
    openConfirm,
    announce,
    firewallFacts = {},
    setFirewallFact = () => {},
    clearFirewallFacts = () => {},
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
  {firewallFacts}
  {setFirewallFact}
  {clearFirewallFacts}
  {dialogOpen}
  {active}
/>
