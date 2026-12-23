# ADR 0004: Privileged firewall helper `oc-firewall`

Date: 2026-12-23 · Status: accepted · Specs: S2, S8 · Log: L8, L49, L51

## Context

A console is reachable from Moonlight only when the host firewall allows its
Sunshine ports from the LAN. In L8 the host's active ufw blocked the spike
slot; manual ufw rules are documented in `docs/FIRST-RUN.md` section d. `ocd`
and the launcher are unprivileged, and the desktop is sacred: no session may
modify host firewall state. The user chose a small privileged helper run via
`pkexec`/polkit, accepting the privileged-helper security surface as a known
risk (plan item 2). An independent adversarial check (L51) found that naive
rule edits could replace/delete user rules, trust a caller's resource limits or
rule numbers, misreport blocked/unmanaged states, and break on bridged LANs;
this ADR records the hardened contract.

## Decision

Ship a new minimal Rust crate `crates/oc-firewall`, installed as root-owned
`/usr/lib/open-console/oc-firewall` with a polkit policy
(`io.github.nicolasmunozc.open-console.firewall`, `auth_admin` for every
session; `auth_admin_keep` was rejected because each CLI call is a separate
process and the convenience does not justify weaker caching).

The helper is a security boundary whose caller is untrusted:

- It accepts only `open`/`close`/`status` and decimal console numbers `1..=8`;
  it computes the seven published ports itself (`base-5`, `base`, `base+21` TCP,
  `base+9..+13` UDP; never the loopback-only web UI `base+1`). No caller ports,
  subnets, paths, backend choices or environment.
- It derives the local source subnet from the kernel (`getifaddrs`) and only
  accepts up, non-loopback, non-point-to-point IPv4 interfaces backed directly
  by a physical device or a bridge, bond or VLAN whose members trace to a
  physical device in sysfs; pure container/VM bridges, veths, tunnels and VPNs
  stay excluded, and USB tethering/modem names are excluded heuristically.
  Only RFC1918 subnets `/16`..`/30` are accepted; public and absurdly
  wide/narrow ranges are refused. `close` works with no LAN subnet.
- It resets inherited process state before working: `RLIMIT_FSIZE`, `CPU`,
  `AS`, `NOFILE`, `NPROC` to sane values, `CORE` to 0, empty signal mask,
  ignored signals back to default; it detaches to its own session/process group
  and blocks termination/job-control signals while holding the lock. If a
  caller-supplied hard limit cannot be raised (no `CAP_SYS_RESOURCE`), it fails
  before changing the firewall instead of producing a false success.
- It supports active ufw and active firewalld:
  - **ufw:** manages only rules in the exact tagged form
    `allow from <subnet> to any port <p> proto <tcp|udp> comment "open-console
    console <n>"` (compatible with the seven manual rules of FIRST-RUN d).
    Rules are one-per-tuple in ufw, so before adding it checks the same tuple:
    an equivalent user allow satisfies the port, is left and reported; a
    deny/reject/limit or blocking rule refuses `open` with exit `5` before any
    change. Deletion is always by rule specification with the exact comment
    (never by rule number), with the tag re-checked immediately before; only a
    tiny concurrent external-change window remains. Stored (`ufw status
    numbered`) and live (`ufw show raw`) rules are both re-listed after every
    mutation, rollback and timeout, and results are reported from observed
    state; divergence between live and stored is reported, never hidden.
  - **firewalld:** rich rules cannot carry our tag, so the helper never treats
    them as its own nor modifies/removes them. It manages firewalld **direct**
    rules in runtime and permanent mode with the exact comment tag:
    `ipv4 filter INPUT 0 -s <subnet> -p <proto> --dport <p> -m comment
    --comment "open-console console <n>" -j ACCEPT`. Only direct rules with the
    exact tag and canonical shape are removed, so a user's rich rule for another
    subnet on the same port survives. Rich/direct `drop`/`reject` rules covering
    our ports make `open` refuse with exit `5` and `status` report `blocked`.
  - **raw nftables/iptables:** filter input policy `drop`/`reject` or any input
    drop/reject rule (including nftables `accept` policy chains ending in or
    jumping to drop/reject) are detected and reported as `unmanaged` with exact
    rules the user can add, never edited (L49: a rule in a separate table cannot
    override another table's drop). No firewall is a successful no-op. Both
    active managed backends are refused as ambiguous.
- It is hardened as a root program: cleared child environment, fixed absolute
  tool paths, no shell, `umask 077`, cwd `/`, child timeouts and bounded output,
  root-owned flock lock released before final output, safe writes with closed
  stdio, and no test overrides in release builds.
- `open` is idempotent and transactional per console with rollback reported
  from observed state; `close` removes only exact tagged rules across previous
  subnets, reports observed partial failures precisely (exit 4) and retries
  converge. `status` is read-only, exits `6` when unprivileged root is the only
  missing thing, and prints stable tab-separated `backend` and
  `open|closed|partial|blocked|unmanaged` state.

## Consequences

- `ocd` (T8c) stays unprivileged and calls `pkexec /usr/lib/open-console/oc-firewall`
  on console create/remove and explicit firewall commands; `docs/FIRST-RUN.md`
  documents the helper and keeps the manual ufw fallback.
- A bug in the helper is a root security boundary bug: keep it small (std +
  libc only), argument-validated and covered by CLI tests plus an ignored
  rootless-Podman integration test with real ufw, firewalld and nftables.
- ufw's live/stored split is verified with `ufw show raw` in addition to `ufw
  status numbered`; a low inherited file-size limit is reset, and an
  unraisable hard limit fails safely.
- firewalld direct rules are global to INPUT (not zone-scoped); rich rules stay
  entirely user-owned.
- The human installs the binary and policy with sudo (commands in
  `crates/oc-firewall/README.md`); agents never install into `/usr`. Uninstall
  first runs `close 1 2 3 4 5 6 7 8`.
