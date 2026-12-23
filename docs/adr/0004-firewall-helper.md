# ADR 0004: Privileged firewall helper `oc-firewall`

Date: 2026-12-23 · Status: accepted · Specs: S2, S8 · Log: L8, L49

## Context

A console is reachable from Moonlight only when the host firewall allows its
Sunshine ports from the LAN. In L8 the host's active ufw blocked the spike
slot; manual ufw rules are documented in `docs/FIRST-RUN.md` section d. `ocd`
and the launcher are unprivileged, and the desktop is sacred: no session may
modify host firewall state. The user chose a small privileged helper run via
`pkexec`/polkit, accepting the privileged-helper security surface as a known
risk (plan item 2).

## Decision

Ship a new minimal Rust crate `crates/oc-firewall`, installed as root-owned
`/usr/lib/open-console/oc-firewall` with a polkit policy
(`io.github.nicolasmunozc.open-console.firewall`, active local sessions
`auth_admin_keep`, other sessions `auth_admin`, never passwordless).

The helper is a security boundary whose caller is untrusted:

- It accepts only `open`/`close`/`status` and decimal console numbers `1..=8`;
  it computes the seven published ports itself (`base-5`, `base`, `base+21` TCP,
  `base+9..+13` UDP; never the loopback-only web UI `base+1`). No caller ports,
  subnets, paths, backend choices or environment.
- It derives the local source subnet from the kernel (`getifaddrs`) and only
  accepts physical, non-loopback, non-tunnel IPv4 interfaces with RFC1918
  subnets `/16`..`/30`; public and absurdly wide/narrow ranges are refused.
- It supports active ufw (tagged per-console rules) and active firewalld
  (rich rules in runtime and permanent mode, exact canonical shape because rich
  rules have no comment). Raw nftables/iptables input drop policies are
  detected and reported with rules the user can add, never edited (L49: a rule
  in a separate table cannot override another table's drop). No firewall is a
  successful no-op. Both active managed backends are refused as ambiguous.
- It is hardened as a root program: cleared child environment, fixed absolute
  tool paths, no shell, `umask 077`, cwd `/`, child timeouts and bounded output,
  root-owned flock lock, safe writes with closed stdio, and no test overrides
  in release builds.
- `open` is idempotent, compatible with the manual ufw form, transactional with
  rollback; `close` removes only the exact console tag (across previous
  subnets), reports partial failures precisely (exit 4) and retries converge.
  `status` prints stable tab-separated `backend` and
  `open|closed|partial|unmanaged` state.

## Consequences

- `ocd` (T8c) can stay unprivileged and call `pkexec /usr/lib/open-console/oc-firewall`
  on console create/remove; `docs/FIRST-RUN.md` can drop manual ufw rules later.
- A bug in the helper is a root security boundary bug: keep it small (std +
  libc only), argument-validated and covered by CLI tests plus an ignored
  rootless-Podman integration test with real ufw/firewalld.
- firewalld rich rules cannot carry a comment tag; only the exact canonical
  private-subnet rule on a console's published port set is managed there.
- The human installs the binary and policy with sudo (commands in
  `crates/oc-firewall/README.md`); agents never install into `/usr`.
