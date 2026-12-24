# oc-firewall

Minimal privileged helper for Open Console's firewall rules (T8b, specs S2/S8,
log L8/L49).

It opens or closes **one console's** published Sunshine ports for the **local
LAN subnet only**, through `pkexec` + polkit, so `ocd` and the launcher stay
unprivileged. Its caller and every argument are untrusted.

## Contract

```text
oc-firewall open <n> [<n>...]
oc-firewall close <n> [<n>...]
oc-firewall status <n>
oc-firewall help | --version
```

- `<n>` is a canonical decimal console number in `1..=8` (same range as `ocd`).
  Signs, whitespace, leading zeros, paths, ports, subnets, backends and
  environment values from the caller are rejected with exit `2`; nothing is
  changed.
- The helper computes the port table itself: base = `28989 + 100*(n-1)`;
  exactly `base-5`, `base`, `base+21` TCP and `base+9`, `+10`, `+11`, `+13` UDP.
  `base+1` (Sunshine web UI) is never opened. A test pins this table to
  `crates/ocd/src/console.rs` and `publish_ports` in `crates/ocd/src/runtime.rs`.
- The source is the local subnet(s) derived by the helper from the kernel
  (`getifaddrs`): only up, non-loopback, non-point-to-point interfaces that are
  either backed directly by a physical device or are a bridge, bond or VLAN
  whose members trace to a physical device (`/sys/class/net`). Pure
  container/VM bridges, veths, tunnels and VPNs stay excluded, and USB
  tethering/modem interface names (`usb*`, `rndis*`, `wwan*`, `wwp*`, `rmnet*`,
  `ccmni*`, `pdp*`, `bnep*`) are excluded by a documented name heuristic. Only
  RFC1918 private IPv4 networks with a prefix between `/16` and `/30` are used;
  public/loopback/link-local/CGNAT and wider/narrower masks are refused. A
  usable subnet is required for `open` and `status`; `close` works with no LAN.
- Every rule is tagged `open-console console <n>` where the backend allows it.
- `open` is idempotent. For ufw, **`ufw show added` is the only source of
  rules** (all user rule forms, in chain order; it works while ufw is
  disabled and has no packet counters). ufw evaluates IPv4 input rules in that
  order with first match:
  - A rule is ours only in the exact canonical form and exact comment tag
    `ufw allow from <lan-subnet> to any port <p> proto <tcp|udp> comment
    'open-console console <n>'` (compatible with the manual rules of
    `docs/FIRST-RUN.md` section d); `open` leaves it unchanged and `status`
    counts it.
  - A plain allow satisfies a port only when it has an **explicit IPv4 source**
    covering the whole LAN subnet and covers the published port (for example
    `ufw allow from <lan>`, no protocol, a matching range or list). The helper
    leaves it, reports it as already allowed, adds nothing for that port, and
    `close` never removes it. A source-less allow (including `ufw allow <port>`
    and IPv6-only leftovers printed without a source) never satisfies a port:
    `open` adds our own rule and the user's rule stays byte-identical.
    Unparsable allows neither satisfy a port nor break commands.
  - Any deny/reject/limit rule that may match one of the seven published ports
    from any address of the LAN subnet and precedes an effective allow is a
    conflict: `open` refuses before changing anything, names the rule and exits
    `5`; `status` reports `blocked`. Bare ports, both protocols, missing
    protocol, ranges, lists, application profiles, source ports/apps,
    destination addresses, interfaces, `log`/`log-all`, `in`/`out`/`route`,
    `any` and forms that cannot be parsed are either proven unrelated (for
    example a disjoint IPv4/IPv6 source or a destination port outside ours) or
    treated as conflicts. Source ports and source apps restrict an allow (such
    an allow never satisfies a destination port); denies match by their
    destination ports (any when absent), and a destination app profile is kept
    as unknown ports (never satisfies, may conflict). Source-less denies still
    count as conflicts. `partial` depends only on the seven published ports;
    unrelated rules, including a rule reusing our exact tag in another shape,
    never cause it and are never deleted by us.
  - `close` removes only exact canonical tagged rules across previous subnets;
    it removes and verifies stored ufw tagged rules first, whatever other
    firewall is active or detected (including an unmanaged raw drop), and never
    advises adding rules for `close`; it never removes untagged or differently
    commented user rules, neighbours `1` vs `10`/`11`, or foreign tagged
    shapes.
- **ufw deletion is by rule specification, never by rule number.** The helper
  issues `ufw --force delete allow from <subnet> to any port <p> proto <proto>
  comment "<tag>"`. In ufw 0.36.2 a delete specification only matches that exact
  comment (a wrong comment leaves the rule and prints "Could not delete
  non-existent rule"; omitting the comment would match any comment, which the
  helper never does). The residual race is an external actor replacing a rule
  with an identical exact-tag rule between the re-check and the command (ufw has
  no compare-and-delete transaction).
- **ufw stored rules are verified from `ufw show added`.** After every
  mutation the helper re-lists `ufw show added` and reports from the observed
  state, never from the intended one; it does the same after a rollback or a
  tool timeout. If an added or deleted rule is not observed, the mutation is
  rolled back or reported; rollback derives what to undo from observed state
  (ours now minus ours initially), so a rule stored by a failed or timed-out
  `ufw allow` is removed too, and a rollback that cannot restore the observed
  initial state exits `4`. `ufw show raw` is not used, so packet counters (abbreviated
  or large) never affect the result. `ufw show added` lists IPv6 rules without a
  marker for source-less forms; source-less allows never satisfy an IPv4 port
  (so a v6-only leftover cannot yield `open`), explicit IPv6 sources are
  ignored as unrelated, and source-less denies stay conflicts.
- **ufw installed but disabled:** `close` first reads stored rules with `ufw
  show added`, removes exact tagged rules by specification and verifies they are
  gone, whether ufw is disabled with another firewall active, detected as
  unmanaged, or stopped; it never enables ufw. If it cannot read or remove them
  it reports that they remain and exits non-zero. When firewalld is also active,
  both its rules and the stored ufw rules are cleared.
- **Custom chains outside ufw's own rules are not evaluated** (`before.rules`,
  `after.rules`, Docker, Tailscale, other iptables/nftables chains). The helper
  reads only `ufw show added`; a drop/reject rule added outside ufw must be
  reported to the user, not inferred.
- Backends (fixed absolute tool paths, no shell, cleared environment):
  - active **ufw**: adds/removes `ufw allow from <subnet> to any port <p> proto
    <tcp|udp> comment "open-console console <n>"`; deletes by specification.
  - active **firewalld**: adds/removes **direct rules** in runtime **and**
    permanent mode, with the exact comment tag:
    `firewall-cmd --direct --add-rule ipv4 filter INPUT 0 -s <subnet> -p
    <tcp|udp> --dport <p> -m comment --comment "open-console console <n>" -j
    ACCEPT`.
    Rich rules cannot carry a comment/tag, so they are never guessed to be ours
    and are **never modified or removed** (a user's rich rule for another subnet
    on the same port survives open/close). Only direct rules with the exact
    comment tag and canonical shape are removed. A firewalld `drop`/`reject`
    rich rule (or direct rule) covering a published port makes `open` refuse
    with exit `5` and `status` report `blocked`.
  - **raw nftables or iptables** with a filter input `DROP`/`REJECT` policy or
    any input drop/reject rule (including nftables chains whose policy is
    `accept` but that end in drop/reject, directly or through a jumped chain):
    never changed; `open` (and `close` when ufw is not installed) prints an
    explanation and exact commands, exit `3`. When ufw is installed, `close`
    clears stored ufw rules first instead and never advises adding rules.
    `status` reports `unmanaged` rather than `none`/`open`.
  - both ufw and firewalld active: refuse (ambiguous), exit `1`, change nothing.
    Installed-but-inactive backends are ignored for `open`/`status`; `close`
    handles a disabled ufw as above, and for a stopped firewalld reports that
    stored permanent tagged rules were not removed or verified and exits
    non-zero (or exits non-zero when `firewall-offline-cmd` still lists our
    tag).
  - no firewall: success, prints `console <n>: no firewall, nothing to do`.
- `open` is transactional per console: a failure rolls back rules added or
  removed in that run. Rollback results and partial failures are reported from
  the observed rule state; if rollback itself leaves changes or its state cannot
  be verified, exit `4` lists the observed differences and retrying converges.
  `close` reports exactly how many rules were observed removed and what failed,
  exits `4` when partially closed, and retrying removes the rest.
- Mutating runs serialize on a root-owned lock: directory `/run/open-console`
  (`0700`, root-owned, not group/other writable) and file
  `/run/open-console/oc-firewall.lock` (`0600`, `flock`). A busy lock times out
  with exit `1` and no changes. The lock is released before final stdout/stderr
  output, so a caller holding a full pipe cannot block another run.

### Process hardening

Before doing any work the helper resets inherited limits (`RLIMIT_FSIZE`,
`RLIMIT_CPU`, `RLIMIT_AS`, `RLIMIT_NOFILE`, `RLIMIT_NPROC` to sane values,
`RLIMIT_CORE` to `0`), clears the signal mask and resets ignored signals to
default. If a caller-supplied **hard** limit cannot be raised to a sane minimum
(only possible when not running with `CAP_SYS_RESOURCE`, unlike root through
pkexec), the helper fails with exit `1` before touching the firewall instead of
reporting a false success. It moves to its own session/process group and blocks
`SIGINT`/`SIGTERM`/`SIGHUP`/`SIGQUIT` and terminal job-control signals while
holding the lock, so a run finishes (or rolls back) instead of dying halfway.

### Exit codes

| Code | Meaning |
| --- | --- |
| `0` | success (including idempotent no-op and no firewall) |
| `1` | runtime error: not root for `open`/`close`, no usable LAN subnet, backend query/apply failure, lock timeout, unraisable inherited limits, or rollback succeeded (no changes remain) |
| `2` | usage or validation error; nothing touched |
| `3` | unmanaged raw nftables/iptables filtering or drop/reject rules; nothing changed, suggested rules printed to stderr |
| `4` | partial failure: some rules changed and remain; exact observed state on stderr; retry converges |
| `5` | conflict with a user firewall rule (same-tuple deny/reject/limit, earlier blocking rule, firewalld drop/reject, ...); nothing changed, rule named on stderr |
| `6` | `status` needs root; no firewall was touched (so `ocd` prompts for pkexec only in this case) |

### `status`

`status <n>` is read-only. When run as root (or through `.debug` test override)
it queries the firewall without locking or changing anything. When run as an
unprivileged user it exits `6` with a "status requires root" message before
touching any tool, so callers never misread a privilege problem as a real
firewall failure.

Stable tab-separated output (one key/value per line, stdout):

```text
console	1
backend	ufw
state	open
```

- `backend`: `ufw`, `firewalld`, `nftables`, `iptables` or `none`.
- `state`: `open`, `closed`, `partial`, `blocked` or `unmanaged`.
  - `open`: every published port for every current LAN subnet is satisfied by
    exact tagged rules or a plain ufw allow with an explicit IPv4 source covering
    the LAN and port or a richer allow covering them (ufw), both runtime and
    permanent direct rules exist (firewalld), with no preceding blocking rule or
    stale tagged rule. For `backend none` there is no firewall, so the state is
    `open`.
  - `closed`: none of the seven published ports is allowed and there is no
    preceding block or stale tagged rule. Rules for other ports, other private
    subnets or foreign tagged shapes do not change this.
  - `partial`: some published ports are allowed and some are not, rules are
    stale (previous subnet), or runtime-only/permanent-only (firewalld).
  - `blocked`: a deny/reject/limit rule that may match a published port from the
    LAN and precedes an effective allow (ufw, in any parsed or unparsable form),
    a firewalld drop/reject rich or direct rule, or an unevaluable/truncated
    rule that may block.
  - `unmanaged`: raw nftables/iptables filtering or drop/reject rules detected.

`status` does not create the lock file and formats stdout/stderr without
panicking if fds 0/1/2 are closed.

## Threat model

`oc-firewall` runs as root through pkexec. Treat the invoking user and its
arguments as hostile:

- Only validated console numbers from `1..=8`; no caller-supplied ports,
  subnets, interface names, backend choices, paths or environment.
- Tools are fixed absolute binaries (`/usr/sbin/ufw`, `/usr/bin/firewall-cmd`,
  ...) invoked with exact argument vectors, never through a shell. Child
  environment is cleared to `PATH=/usr/sbin:/usr/bin:/sbin:/bin`, `LC_ALL=C`,
  `LANG=C`; cwd is `/`; umask is `077`. Inherited resource limits, signal masks
  and ignored dispositions are reset, and children get their own process group.
- Every child has a timeout and process-group kill on expiry, and stdout/stderr
  are capped (256 KiB) so a tool cannot exhaust memory.
- The lock lives in a root-owned `0700` directory with `O_NOFOLLOW`; no helper
  writes anything except through the firewall tool and the lock file.
- Only the seven published ports from private LAN subnets `/16`..`/30` can be
  opened. Public, loopback, link-local, CGNAT and overly broad/narrow subnets
  are refused. Web UI `base+1` is never opened.
- Test overrides (`OCF_TEST_*`) are compiled only in debug builds
  (`cfg(debug_assertions)`) and are absent from release builds; an ignored
  release test proves the release binary ignores them and refuses non-root
  `open` before touching any tool.
- `ocd` calls this helper only for console create/delete and explicit firewall
  commands (T8c).

Known limits: ufw has one rule per tuple and no compare-and-delete transaction;
the helper re-checks the tag immediately before a specification delete and
includes the exact comment in the specification (ufw 0.36.2 matches it), leaving
only an external actor replacing the rule with an identical exact-tag rule in
that short window, and a root/other actor adding the identical canonical rule
in the middle of `open` (indistinguishable from ours; documented accepted race).
`ufw show added` is the only ufw source: custom chains and rules outside ufw's
own rules (`before.rules`, `after.rules`, Docker, Tailscale, other firewall
tables) are not evaluated. A newline in a user comment makes `show added`
unparsable and fails safe (refuses `open`). ufw's IPv6 rules with a source-less
form are indistinguishable from IPv4 in `show added`: they never satisfy an
allow, and source-less denies count conservatively. USB tethering/modem exclusion and bridge/bond/VLAN detection
are based on sysfs membership and interface-name heuristics. Raw
nftables/iptables tables cannot be overridden safely by adding rules in another
table, hence detection/report only (L49). Firewalld direct rules apply globally
to the INPUT chain (not per zone); the helper still scans all zone rich rules
when detecting blocking conflicts.

## Install (run by the human with sudo; agents never run these)

```sh
cd /path/to/open-console
cargo build --release -p oc-firewall
sudo install -Dm755 target/release/oc-firewall /usr/lib/open-console/oc-firewall
sudo install -Dm644 packaging/polkit/io.github.nicolasmunozc.open-console.firewall.policy \
  /usr/share/polkit-1/actions/io.github.nicolasmunozc.open-console.firewall.policy
```

The polkit policy uses `auth_admin` for active, inactive and any sessions: every
`ocd`/helper invocation is a separate process, so a short-lived
`auth_admin_keep` grant tied to the calling process would not reliably avoid the
next prompt and is not worth the weaker caching behaviour.

Check the policy parses:

```sh
xmllint --noout packaging/polkit/io.github.nicolasmunozc.open-console.firewall.policy
pkaction --action-id io.github.nicolasmunozc.open-console.firewall --verbose
```

Uninstall (first remove this helper's rules for every console; then remove the
binary and policy):

```sh
sudo /usr/lib/open-console/oc-firewall close 1 2 3 4 5 6 7 8
sudo rm /usr/lib/open-console/oc-firewall
sudo rm /usr/share/polkit-1/actions/io.github.nicolasmunozc.open-console.firewall.policy
sudo rmdir /usr/lib/open-console 2>/dev/null || true
```

The helper does not install or enable a firewall; it only edits rules of an
already active ufw or firewalld.

## Tests

Unit/CLI tests use fake ufw/firewalld/nft/iptables tools in temp directories that
behave like the real tools (ufw replaces a rule on the same tuple and updates its
comment; firewalld has runtime and permanent modes) and never touch the host
firewall:

```sh
cargo test -p oc-firewall
cargo build --release -p oc-firewall
cargo test -p oc-firewall --test release_overrides -- --ignored --nocapture
```

Ignored container test with real ufw, real firewalld and real nftables in
rootless Podman (own network namespace with NET_ADMIN inside, neighbours
1/10/11, user rules, conflict/rollback, low file-size limit, concurrent rule
insertion, no-LAN close, blocked states, foreign tagged shapes, delete-by-comment,
user identical rules surviving open/close, ordering with a deny before and after,
source-less IPv6 leftovers, disabled-ufw close under an unmanaged raw drop, and
firewalld-active close clearing stored ufw rules,
ranges/lists/app profiles/destinations/interfaces, LAN-wide allow, disabled-ufw
close, rich-rule preservation and unmanaged raw drop rules); builds and removes
its `oc-firewall-test:*` images:

```sh
cargo test -p oc-firewall --test container_firewalls -- --ignored --nocapture
```
