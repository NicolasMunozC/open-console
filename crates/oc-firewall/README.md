# oc-firewall

Minimal privileged helper for Open Console's firewall rules (T8b, specs S2/S8, log L8/L49).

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
  (`getifaddrs`): only up, physical, non-loopback, non-point-to-point, non-docker/
  podman/veth/bridge/VPN/tunnel interfaces; only RFC1918 private IPv4 networks
  with a prefix between `/16` and `/30` (public/loopback/link-local/CGNAT and
  wider/narrower masks are refused). No usable subnet is a hard failure.
- Every rule is tagged `open-console console <n>` where the backend allows it
  (ufw and raw instructions). `open` is idempotent and reuses an existing
  manual rule with the same tag/subnet/port/proto instead of duplicating it.
  `close` removes only rules whose tag matches the exact console number and
  also removes rules left for a previous subnet; it never removes untagged
  user rules or neighbours `1` vs `10`/`11`.
- Backends (fixed absolute tool paths, no shell, cleared environment):
  - active **ufw**: adds/removes `ufw allow from <subnet> to any port <p> proto
    <tcp|udp> comment "open-console console <n>"`; deletes by numbered rule.
  - active **firewalld**: rich rules in runtime **and** permanent mode in the
    interface's zone (or the default zone):
    `rule family="ipv4" source address="<subnet>" port port="<p>" protocol="<tcp|udp>" accept`.
    firewalld rich rules have no comment field; only rules matching this exact
    canonical private-subnet shape on the console's published ports are treated
    as the helper's. Any extra feature (log/limit/reject/other port/public
    source) is a user rule and is left alone.
  - **raw nftables or iptables** with a filter input `DROP` policy: never
    changed; prints an explanation and exact commands the user can add, exit
    `3`.
  - both ufw and firewalld active: refuse (ambiguous), exit `1`, change nothing.
    Installed-but-inactive backends are ignored; only the active one is used.
  - no firewall: success, prints `console <n>: no firewall, nothing to do`.
- `open` is transactional per console: a failure rolls back rules added or
  removed in that run. If rollback itself fails, the remaining changes are
  reported exactly and the exit code is `4`; retrying converges. `close` reports
  exactly what was removed and what failed, exits `4` when partially closed, and
  retrying removes the rest.
- Mutating runs serialize on a root-owned lock: directory `/run/open-console`
  (`0700`, root-owned, not group/other writable) and file
  `/run/open-console/oc-firewall.lock` (`0600`, `flock`). A busy lock times out
  with exit `1` and no changes.

### Exit codes

| Code | Meaning |
| --- | --- |
| `0` | success (including idempotent no-op and no firewall) |
| `1` | runtime error: not root, no usable LAN subnet, backend query/apply failure, lock timeout; no changes remain (or rollback succeeded) |
| `2` | usage or validation error; nothing touched |
| `3` | unmanaged raw nftables/iptables filtering policy; nothing changed, suggested rules printed to stderr |
| `4` | partial failure: some rules changed and remain; exact details on stderr; retry converges |

### `status`

`status <n>` is read-only. It does not require root, but it is honest: if the
firewall tool requires root to read its rules, it exits `1` with the tool error
instead of guessing. `ocd` may call it directly or through `pkexec` when it
needs an authoritative answer.

Stable tab-separated output (one key/value per line, stdout):

```text
console	1
backend	ufw
state	open
```

- `backend`: `ufw`, `firewalld`, `nftables`, `iptables` or `none`.
- `state`: `open`, `closed`, `partial` or `unmanaged`.
  - `open`: the exact published port rules exist for every current LAN subnet
    (ufw/firewalld). For `backend none` there is no firewall, so the console is
    reachable and the state is `open`.
  - `closed`: no rules for this console exist.
  - `partial`: some rules are missing, duplicate, stale (previous subnet),
    runtime-only/permanent-only (firewalld), or otherwise not exact.
  - `unmanaged`: raw nftables/iptables filtering policy detected.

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
  `LANG=C`; cwd is `/`; umask is `077`.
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
- `ocd` will call this helper only for console create/delete (T8c).

Known limits: firewalld rich rules cannot carry a comment, so a hand-written
rule identical to the helper's canonical shape and private subnet on the same
console port set is indistinguishable; other user rich rules are untouched.
Raw nftables/iptables tables cannot be overridden safely by adding rules in
another table, hence detection/report only (L49).

## Install (run by the human with sudo; agents never run these)

```sh
cd /path/to/open-console
cargo build --release -p oc-firewall
sudo install -Dm755 target/release/oc-firewall /usr/lib/open-console/oc-firewall
sudo install -Dm644 packaging/polkit/io.github.nicolasmunozc.open-console.firewall.policy \
  /usr/share/polkit-1/actions/io.github.nicolasmunozc.open-console.firewall.policy
```

Check the policy parses:

```sh
xmllint --noout packaging/polkit/io.github.nicolasmunozc.open-console.firewall.policy
pkaction --action-id io.github.nicolasmunozc.open-console.firewall --verbose
```

Uninstall:

```sh
sudo rm /usr/lib/open-console/oc-firewall
sudo rm /usr/share/polkit-1/actions/io.github.nicolasmunozc.open-console.firewall.policy
sudo rmdir /usr/lib/open-console 2>/dev/null || true
```

The helper does not install or enable a firewall; it only edits rules of an
already active ufw or firewalld.

## Tests

Unit/CLI tests use fake ufw/firewalld/nft/iptables tools in temp directories and
never touch the host firewall:

```sh
cargo test -p oc-firewall
cargo build --release -p oc-firewall
cargo test -p oc-firewall --test release_overrides -- --ignored --nocapture
```

Ignored container test with real ufw and real firewalld in rootless Podman
(own network namespace with NET_ADMIN inside, neighbours 1/10/11, user rule);
builds and removes its `oc-firewall-test:*` images:

```sh
cargo test -p oc-firewall --test container_firewalls -- --ignored --nocapture
```
