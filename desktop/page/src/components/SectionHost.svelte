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
    retainFirewallFacts = () => {},
    nextFirewallFactSeq = () => 0,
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
  {retainFirewallFacts}
  {nextFirewallFactSeq}
  {dialogOpen}
  {active}
/>
