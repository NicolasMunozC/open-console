# First run on the PC (T5f)

The first real run of the Open Console product on the PC, done by its owner
(Nicolas). It installs `ocd` as a systemd user service, starts one remote
console from the console image, streams it with Moonlight, picks profile A or B
(the two Steam accounts signed in during phase 0), launches a game from the
terminal, switches profile and stops everything.

What this test proves (specs covered: **S1**, **S2** partially, **S6**, **S8**,
**S9**):

- the daemon runs as a systemd user service, survives a restart without killing
  consoles, and rebuilds its state from the running container;
- a console is an isolated session (video, audio, gamepads) that the desktop
  does not notice: no window, no input, no audio on the PC desktop;
- profiles A and B from phase 0 are registered in place and can play a game
  inside the console, each with its own account, saves and Steam layer;
- the real Steam library is **never written** by a console: it is mounted
  read-only into the console and the game files are read-only inside profiles.

This document also carries the pending T6e phone checklist (step f): the
launcher's full interactive flow with the on-screen pad and real Steam, and
Moonlight finding the console by itself on the LAN (L62). What it does
**not** cover yet: the entry on the TV and the one-hour TV run (T7). The
launcher starts in the session by itself and shows the profile picker.
Nothing here writes to the real Steam library
(`~/.local/share/Steam/steamapps`) and nothing runs the host's `steam`.

Commands are run from the repository root unless said otherwise. `ocd` is
`~/.local/bin/ocd` after step b (if your `PATH` does not include
`~/.local/bin`, use the full path).

Copy only the lines inside a code block: the ``` lines are not part of the
command. Blocks work unchanged in both bash and fish; where a shell needs a
different form, both versions are shown (bash first, then fish).

## a. Host preparation (once, needs sudo)

This creates the eight console input groups and installs two udev rules: one
keeps each console's virtual gamepad off the desktop, and one grants the PC's
active desktop user read/write access to `/dev/uhid` for rootless Podman. The
`/dev/uhid` rule (`71-open-console-uhid.rules`) has **not been tried on a real
host yet**. After installing it, a reboot may be needed when the `uhid` module
is not loaded; access exists only while the user has an active local session,
so a console started before login (linger) or only over SSH has no controllers.
Agents never run this: you do.

Check rootless Podman's subgid range first (expected: `<user>:100000:65536`):

```sh
grep "^$USER:" /etc/subgid
```

Run from the repository root:

```sh
sudo groupadd -r -g 102010 oc-console-1
sudo groupadd -r -g 102011 oc-console-2
sudo groupadd -r -g 102012 oc-console-3
sudo groupadd -r -g 102013 oc-console-4
sudo groupadd -r -g 102014 oc-console-5
sudo groupadd -r -g 102015 oc-console-6
sudo groupadd -r -g 102016 oc-console-7
sudo groupadd -r -g 102017 oc-console-8

sudo install -m 644 images/console/host/72-open-console-console-input.rules /etc/udev/rules.d/
sudo install -m 644 images/console/host/71-open-console-uhid.rules /etc/udev/rules.d/
sudo udevadm control --reload
sudo udevadm trigger --subsystem-match=misc --sysname-match=uhid
```

The console input udev file name must sort **before** the phase-0 spike rule
(`72-open-console-slot-input.rules`); keep it as is. The spike rule file is not
replaced or removed.

Check:

```sh
getent group oc-console-1 oc-console-2 oc-console-3 oc-console-4 \
    oc-console-5 oc-console-6 oc-console-7 oc-console-8
cmp images/console/host/72-open-console-console-input.rules \
    /etc/udev/rules.d/72-open-console-console-input.rules
cmp images/console/host/71-open-console-uhid.rules \
    /etc/udev/rules.d/71-open-console-uhid.rules
test -r /dev/uhid && test -w /dev/uhid && echo "uhid readable and writable"
test -f /etc/udev/rules.d/72-open-console-slot-input.rules && echo "spike rule kept"
```

Expected: eight `oc-console-N:x:102010..102017:` lines, both `cmp` silent
(identical), `uhid readable and writable` and `spike rule kept`. If `groupadd`
says the group exists, check with
`getent group oc-console-1` that its gid is the one above before continuing
(`gid` mismatch makes `ocd console start 1` fail with a mapping error).

To undo this later (the spike rule file stays):

```sh
sudo rm /etc/udev/rules.d/71-open-console-uhid.rules
sudo rm /etc/udev/rules.d/72-open-console-console-input.rules
sudo udevadm control --reload
sudo udevadm trigger --subsystem-match=misc --sysname-match=uhid
sudo groupdel oc-console-1
sudo groupdel oc-console-2
sudo groupdel oc-console-3
sudo groupdel oc-console-4
sudo groupdel oc-console-5
sudo groupdel oc-console-6
sudo groupdel oc-console-7
sudo groupdel oc-console-8
```

## b. Build the image and `ocd`, install the binary and the service

```sh
podman build -t localhost/open-console:dev -f images/console/Containerfile .
cargo build --release -p ocd
install -Dm755 target/release/ocd ~/.local/bin/ocd
install -Dm644 packaging/systemd/ocd.service ~/.config/systemd/user/ocd.service
systemctl --user daemon-reload
systemd-analyze --user verify ~/.config/systemd/user/ocd.service   # silent if fine
systemctl --user enable --now ocd.service
```

Check:

```sh
~/.local/bin/ocd --version          # ocd 0.1.0
systemctl --user is-active ocd.service   # active
~/.local/bin/ocd status
```

Expected `status` output (no profiles or consoles yet):

```text
ready	yes
version	0.1.0
```

If it fails:

- `~/.local/bin/ocd: No such file or directory`: step `cargo build --release -p ocd`
  was not run or failed; `install` needs the file `target/release/ocd`.
- `systemd-analyze` complains about an unknown directive: your systemd is too
  old for `RestartSteps`/`RestartMaxDelaySec` (needs 254+); report it.
- `systemctl --user is-active` is `failed`: `systemctl --user status ocd.service`
  and `journalctl --user -u ocd.service -n 50 --no-pager`. A common cause is
  another `ocd serve` already running for this user
  (`ocd: another ocd daemon is already running for this user`); stop it and
  `systemctl --user start ocd.service`.

The unit uses `KillMode=process` on purpose: stopping or restarting the daemon
must not take running consoles down (the container's `conmon` process lives in
the service's cgroup). `TimeoutStopSec=15` therefore bounds only `ocd`'s own
shutdown, not a console stop or a client's 60 s graceful close. You will check
that in step f.

### Updating an existing install

A running console keeps the image it was started with, so stop it first. From
the repository root, rebuild the image and `ocd` and reinstall:

```sh
ocd console stop 1
podman build -t localhost/open-console:dev -f images/console/Containerfile .
cargo build --release -p ocd
install -Dm755 target/release/ocd ~/.local/bin/ocd
systemctl --user restart ocd.service
ocd console start 1
```

Stop every other running console the same way (`ocd console stop <n>`): a new
console start is what uses the rebuilt image and binary.

## c. Register profiles A and B in place, create console 1

The two phase-0 profiles are the Steam homes under `spikes/.state`. They hold
the signed-in accounts: `ocd` registers them **in place** (never copies, moves
or writes to them), and they must not be deleted or shared.

Profiles can also be added without `--home`: `ocd profile add <id> --name
"<name>"` creates a private folder at `$XDG_DATA_HOME/open-console-profiles/<id>`
(default `~/.local/share/open-console-profiles/<id>`). An existing default
folder is reused only when it is empty and yours (owned by you); a non-empty
one is refused and can be passed explicitly with `--home` if it is the folder
you want. The phase-0 accounts below must keep using their existing homes
with `--home`.

Before registering, make sure no phase-0 spike slot is still running with those
homes:

```sh
podman ps -a --format '{{.Names}}' | grep -E 'oc-(probe|slot-spike|moonlight-probe|lib-owner)' || echo "no spike containers"
```

Expected: `no spike containers`. If something is listed, stop that spike first
from its own `spikes/0X-…` directory (`./run.sh down p`/`q`, see its README).

Register both profiles (absolute paths; `$PWD` is the repository root):

```sh
ocd profile add a --name "Profile A" --home "$PWD/spikes/.state/steam-a/home"
ocd profile add b --name "Profile B" --home "$PWD/spikes/.state/steam-b/home"
ocd profile list
```

Expected:

```text
added profile 'a'
added profile 'b'
a	Profile A	<repo>/spikes/.state/steam-a/home
b	Profile B	<repo>/spikes/.state/steam-b/home
```

Then create the first console. Its Sunshine base port is fixed at creation
(`28989 + 100*(n-1)`) and never changes:

```sh
ocd console add
ocd console list
ocd status
```

Expected:

```text
added console 1 (port 28989): Open Console 1
1	Open Console 1	28989
```

Use `ocd console add --name "TV comedor"` if you want a different display name:
it is the Sunshine host name in Moonlight and the `en uso en <nombre>` text
when the profile is in use elsewhere. The port does not depend on the name.

`console add` also tries to open the new console's firewall ports with the
`oc-firewall` helper through `pkexec`. Step d installs that helper; until then
the console is still created and the command prints an install reminder on
stderr. Use `--no-firewall` when you want to skip the automatic firewall step
(`console remove` accepts it too).

If it fails:

- `ocd: profile home does not exist: …` or `ocd: profile home is not a
  directory: …`: with `--home`, run the command from the repository root or
  use the real absolute existing directory. Without `--home` the equivalent
  errors name the default folder (`cannot use default profile home …`).
- `ocd: profile 'a' already exists`, `ocd: invalid profile id …` or `ocd:
  profile name must not be empty`: choose another id or fix the name; nothing
  was written.
- `ocd: default profile home '…' already exists and is not empty; pass it
  explicitly as home (--home) if you want to use it`: the default folder
  already holds data; keep it and pass that folder with `--home`, or choose
  another profile id. `ocd` never deletes or reuses its contents implicitly.
- `ocd: default profile folder '…' is not owned by the current user` or
  `ocd: cannot use default profile home '…': component '…' is a symlink;
  symlink components are not followed`: fix `$XDG_DATA_HOME`/ownership, or
  pass an explicit real directory with `--home`; symlinks are never followed.
- `ocd: invalid config …`: the home overlaps `$HOME`, the library, the config
  or the data directory; report the message.
- `console 1 skipped: port … is busy`: another process holds a port of the
  block 28984–29010. Find it with `ss -ltnup | grep -E '2898|2899|2900|2901'`
  and stop that process (or report it).

## d. Firewall helper (install once, then open console 1)

`ocd` and the daemon stay unprivileged. The user's CLI runs the installed
helper `/usr/lib/open-console/oc-firewall` through `pkexec` (system password
prompt) to allow exactly console `n`'s published Sunshine ports from the
local LAN subnet. `console add` and `console remove` do this automatically
after creating or removing a console (skip with `--no-firewall`); existing
consoles created before the helper was installed are opened with
`ocd console firewall <n> open`.

Install the helper and its polkit policy once (needs sudo; agents never run
these). From the repository root, the exact commands from
`crates/oc-firewall/README.md`, building the helper first:

```sh
cargo build --release -p oc-firewall
sudo install -Dm755 target/release/oc-firewall /usr/lib/open-console/oc-firewall
sudo install -Dm644 packaging/polkit/io.github.nicolasmunozc.open-console.firewall.policy \
  /usr/share/polkit-1/actions/io.github.nicolasmunozc.open-console.firewall.policy
```

The policy asks for `auth_admin` on every invocation (no short-lived cached
grant, because each CLI call is a separate process).

Optional checks that the policy parses:

```sh
xmllint --noout packaging/polkit/io.github.nicolasmunozc.open-console.firewall.policy
pkaction --action-id io.github.nicolasmunozc.open-console.firewall --verbose
```

Open console 1's ports (idempotent, so it is fine if `console add` already did):

```sh
ocd console firewall 1 open
```

Enter your password at the pkexec prompt. Check the state with:

```sh
ocd console firewall 1 status
```

`status` is read-only. As your normal user the helper exits `6` meaning only
root is missing; `ocd` then reruns it through `pkexec` for the authoritative
answer, so `status` may prompt once. A real failure (exit `1`, `3`, ...) is
reported without prompting. Expected output:

```text
console	1
backend	ufw
state	open
```

Possible states are `open` (every published port is effectively reachable from
the LAN subnet, whether by the helper's rules or by equivalent/broader user
allows with an explicit IPv4 source such as `ufw allow from <subnet>`),
`closed` (none of the seven ports is allowed and no blocking rule was found),
`partial` (some published ports are missing, or rules are stale; rules for
other ports, other private subnets or foreign tagged shapes do not cause it),
`blocked` (an earlier deny/reject/limit rule in any parsed or unparsable form —
bare port, range, list, app profile, source port/app, destination, interface,
route/out — a firewalld drop rule, or an unevaluable rule may block a published
port; `ocd` also prints a clear warning line) and `unmanaged` (raw
nftables/iptables filtering or drop/reject rules detected). A source-less allow
(including a v6-only leftover printed without a source) never satisfies a
port; `open` adds its own rule and leaves the user rule untouched. Source
ports/apps restrict an allow (never satisfy a destination port); a deny matches
by destination ports, any when absent, and source-less denies still conflict.

To close the rules (for example after removing a console; `console remove`
does it automatically):

```sh
ocd console firewall 1 close
```

`close` and `status` also accept a valid number of a console that no longer
exists and `close` works even with no LAN subnet configured, so cleanup works
from the CLI; `open` requires the console to exist and a LAN subnet. When ufw
is installed but disabled, `close` first removes stored tagged rules with `ufw
show added` and verifies they are gone without enabling ufw, whatever other
firewall is active or detected (including raw drop rules); if it cannot, it
says they remain and exits non-zero. With firewalld active it clears both. When
firewalld is stopped, `close` reports that stored permanent tagged rules were
not removed or verified and exits non-zero.

Any firewall failure never undoes or fails a console add/remove: its stdout
and exit code stay exactly as before, and one stderr line says what happened
and the exact `ocd console firewall <n> open|close` command to retry. A
cancelled password (`pkexec` 126), no authorization or authentication agent
(`127`), an unmanaged raw nftables/iptables firewall (helper `3`, which prints
suggested rules), a partial change (`4`), a conflict with a user rule (`5`,
which names the rule and changes nothing) and other errors all work that way.
When the helper is not installed there is no password prompt, only the exact
install commands above.

The helper computes the ports itself: `base-5`, `base` and `base+21` TCP and
`base+9`, `+10`, `+11`, `+13` UDP (for console 1: 28984, 28989, 29010 TCP and
28998, 28999, 29000, 29002 UDP). It allows only the local LAN subnet (including
a LAN on a bridge, bond or VLAN with a physical member), tags its ufw rules and
firewalld direct rules `open-console console <n>`, and reads ufw's rules only
from `ufw show added` in chain order (`ufw show raw` is not used). A rule is
ours only in the exact canonical form with the exact tag. A plain user allow
with an explicit IPv4 source (for example `ufw allow from <subnet>`, a matching
range/list or no protocol) satisfies the ports it covers and is left in place;
`close` leaves it too. A source-less allow such as `ufw allow 28989/tcp` never
satisfies a port; `open` adds its own rule and leaves the user rule
byte-identical. A deny/reject/limit rule in any form that may cover a
published port from the LAN and precedes the effective allow refuses `open`
with exit `5` and is left untouched. `ufw delete` with the exact specification
only matches the exact comment, so user rules with another comment are never
replaced or removed; deleting ufw rules never uses rule numbers. `28990`
(Sunshine web UI, `base+1`) is published on `127.0.0.1` only and is never
opened. Rules you added by hand following section d carry the same exact tag
(`open-console console <n>`) and form, so the helper recognises them: `open`
reuses them instead of duplicating, `status` reports `open`, and `close`
removes them. On firewalld the helper uses tagged direct rules and never
modifies rich rules (including yours for other subnets); firewalld rich rules
cannot carry a comment, so they are never guessed to be ours. **Limit:** custom
chains outside ufw's own rules (`before.rules`, `after.rules`, Docker,
Tailscale or other firewall tables) are not evaluated by the helper.

### Manual ufw fallback

If you cannot install the helper or use pkexec (or the helper reports an
unmanaged firewall), add the seven rules by hand. Find your local subnet (for
example `192.168.1.0/24`) from:

```sh
ip -4 -o addr show scope global
```

Then, replacing `192.168.1.0/24` in each line with your subnet (plain repeated
commands, so the block works unchanged in bash and fish):

```sh
sudo ufw allow from 192.168.1.0/24 to any port 28984 proto tcp comment 'open-console console 1'
sudo ufw allow from 192.168.1.0/24 to any port 28989 proto tcp comment 'open-console console 1'
sudo ufw allow from 192.168.1.0/24 to any port 29010 proto tcp comment 'open-console console 1'
sudo ufw allow from 192.168.1.0/24 to any port 28998 proto udp comment 'open-console console 1'
sudo ufw allow from 192.168.1.0/24 to any port 28999 proto udp comment 'open-console console 1'
sudo ufw allow from 192.168.1.0/24 to any port 29000 proto udp comment 'open-console console 1'
sudo ufw allow from 192.168.1.0/24 to any port 29002 proto udp comment 'open-console console 1'
sudo ufw status numbered
```

Expected: seven new `ALLOW IN` rules from your subnet with the comment
`open-console console 1` (three `tcp`, four `udp`), and no rule for 28990.
If a same-tuple rule already exists, `ufw allow` replaces it and changes its
comment, so check `ufw status numbered` first and remove/replace deliberately
if the existing rule is yours.

To remove them manually (repeat `status numbered` after each delete, numbers
shift; replace `NUMBER` with the rule number):

```sh
sudo ufw status numbered
sudo ufw delete NUMBER
```

Also remove the old spike rule still open for the phase-0 base port 49289
(block 49284–49310, TCP and UDP, for your subnet):

```sh
sudo ufw status numbered | grep -E '4928[0-9]|4929[0-9]|4930[0-9]|49310'
```

Delete each matching line by its number with `sudo ufw delete NUMBER`. The
product no longer uses those ports; leaving them open is unnecessary exposure.

## Before step e: check the PC with `ocd doctor`

After steps a–d, once the image is built, the user service is installed, and
profiles and a console exist, run `ocd doctor` before starting the console.
It is read-only and safe at any time, whether `ocd serve` is running or
stopped: it never changes anything, never asks for a password, never starts
Steam or a console and never touches a running console.

```sh
ocd doctor
```

Each line is tab-separated:
`<ok|warn|fail|skip>\t<check>\t<what was found>` plus a fourth field with the
exact fix or check command for `warn`, `fail` and `skip`.

For the same checks as one versioned JSON document on stdout, run
`ocd doctor --json`. It prints `{"version": 1, "checks": [...]}` where each
check has `id`, `status`, `found`, `fix` (the same human fix/check text, `null`
for `ok`) and `commands`: an array of exact runnable commands (empty when the
fix only explains prose or offers alternatives, such as removing one of two
conflicting CDI specs). Paths inside commands are quoted so they run in both
bash and fish. Exit code and stderr are exactly the same as `ocd doctor`. The
desktop app's doctor button uses `ocd doctor --json`. Each non-ok check may
also carry an optional additive `action` object beside `commands`: the app
shows a button as the main path for the fixed allowlisted actions (firewall
check/open with `pkexec`, starting or enabling the `ocd` user service without
root, and fixed root fixes such as `modprobe`, enabling Avahi and regenerating
the CDI file), then repeats `ocd doctor --json`. The app never takes a program
or command from the doctor's text and falls back to the old command card when
an action is unknown or malformed; fixes that install files or packages keep
their command under a collapsed detail with `Copiar comando`. Service and
daemon actions are not offered when the user unit is not installed. CDI
actions carry no path in the JSON: the shell picks one of the fixed literal
names `/etc/cdi/nvidia.yaml`, `/var/run/cdi/nvidia.yaml` (and `.json` names)
for the effective spec, and a spec outside that list keeps only its command;
`nvenc` targets the effective spec and has no button when regenerating cannot
fix it. `ocd doctor`
itself remains read-only and never asks for a password. An older `ocd` without
`--json` is reported as too old for the button, with the instruction to run
`ocd doctor` in a terminal, and an older app ignores the additive `action`
field. The full `ocd doctor --json` contract is in `docs/CONFIG.md`. Check
names are
`config`, `profiles`, `library`, `image`, `nvidia_driver`, `cdi`, `stale_cdi`,
`lib32`, `gamepad_groups`, `gamepad_subgid`, `uhid`, `udev_rule`,
`firewall_helper`, `firewall_policy`, `firewall_ports`, `discovery`, `nvenc`,
`disk_space`, `service`, `daemon`. Exit code `0` means no `fail` line
(warnings and skips are allowed); exit `1` prints one `ocd: doctor found ...`
stderr line. Fix each `fail` with the command in its fourth column and run
`ocd doctor` again. `cdi` checks the effective CDI spec using Podman's order
(`/etc/cdi`, then `/var/run/cdi`; the later directory wins for the requested
device `nvidia.com/gpu=all`, and only `.yaml`/`.json` files are read; JSON and
YAML use `hostPath` only). Two specs in one directory defining that device
make Podman fail to resolve it, so `cdi` fails naming both files. A stale spec
that a valid higher-priority spec overrides is a `warn` with the `sudo rm
<file>` fix, so doctor still exits `0`; a stale effective spec is a `fail`
whose fix regenerates the spec in the directory that actually wins; a stale
spec that only names other devices is at most a `warn`. An unreadable, invalid or non-CDI
other spec (empty, comments only, `null`, `{}`, a scalar or no `kind`) is a
`warn` naming the file when a valid spec still provides `nvidia.com/gpu=all`,
and a `fail` only when no valid spec remains; a valid spec of another kind is
ignored.
`uhid` checks real read/write access to `/dev/uhid`; if it fails, its fix
installs `images/console/host/71-open-console-uhid.rules` (not yet tried on a
real host), or, when the installed rule already matches the shipped one, says
to log in locally on the PC or reboot (access exists only during an active
local session). `firewall_ports` reads the helper state without root; if it
says it needs root, run `ocd console firewall 1 status` in a terminal or use
the app's «Comprobar el firewall» button, which asks for the password through
`pkexec` and shows the real result (open or closed, with the time it was
checked) in the card; when it is closed the card then offers «Abrir el
firewall». When several consoles need the same privileged step the app asks
for the password as few times as the fixed helper allows (one prompt for
opening several consoles together; one per console for `status`, because the
helper checks only one console per call) and tells the person before the first
prompt (for example «Tienes 2 consolas: te pedirá la contraseña 2 veces»).
Cancelled prompts, wrong passwords/refusals, a missing agent or `pkexec`, a
missing helper, timeout and a second click while busy each show a clear state;
a check cancelled midway keeps the consoles already checked and names the ones
not checked. While «Abrir el firewall» waits, its button says «Abriendo el
firewall…»; a cancelled, refused or not-started open keeps the earlier closed
result (nothing changed) and shows its code, while a timeout or failed action
drops the old result because the outcome is unknown. Each console keeps its own
checked time (with the date when it is not today), a closed result also offers
«Volver a comprobar», and the headline, counts and badge use the effective
result: all open is correct (and does not show ocd's raw `needs root` line) and
any closed/partial is a problem. The privileged result survives the unprivileged
re-run (which skips it again) only for consoles the current doctor run lists and
only for live consoles: live console-list changes drop removed consoles and
start a recreated index unknown, an in-flight reply for a removed/recreated
console is dropped, and facts are dropped when the daemon reconnects. Console
identity uses the available data (index, name and port); a removal/recreation
with the same index, name and port between two snapshots cannot be detected. A
doctor re-run while an open from the consoles view waits keeps that open's
result, sequence ordering keeps a slow check from overwriting a later open, and
a manual «Volver a revisar» clears old action errors. Only one doctor action runs at a time; the guard lives in the
running host process and is released when the action finishes or times out,
so dropping the page or closing the window never leaves a stuck guard for the
next run. The firewall port check stops after the
first timeout and spends at most 5 seconds in total (default command timeout);
the daemon probe is bounded by the same timeout and sends a real status
request. `nvenc` reports that the library is present for
the loaded driver and that real encoding is not tested by doctor; it never
claims encoding was exercised. `daemon` reports a stopped daemon as a warning
instead of failing. `image` distinguishes a missing image from missing or
broken Podman; `lib32` reports a missing `lib32-nvidia-utils` package as not
installed, a pacman-listed but missing file as a failure naming it, and keeps
other pacman failures as cannot check; and `service` treats
an unreachable user bus as a warning saying cannot check.

## e. Start the console and pair Moonlight

```sh
ocd console start 1
ocd status
podman ps --filter label=open-console.console=1 --format '{{.Names}} {{.Status}}'
```

Expected: `started console 1` (up to ~30 s), then `ocd status` shows

```text
console	1	Open Console 1	28989	running	idle
discovery	announced
discovery_console	1	Open Console 1	announced	Open Console 1
```

and Podman lists `open-console-1 Up …`. `running idle` means the console is up
and no profile is picked yet (the last column is the session state; it becomes
`active` in step f). `discovery announced` means the host's Avahi is publishing
`Open Console 1` (`_nvstream._tcp`, port 28989) on the LAN through D-Bus; if it
says `unavailable` the reason is printed on the same line (for example no
Avahi daemon on the system bus, or `[discovery] enabled = false` in
`config.toml`).

If it fails, the message names the cause:

- `host group 'oc-console-1' for console 1 not found in '/etc/group'; run the one-time host setup in images/console/host/README.md`
  → step a;
- `host group 'oc-console-1' … cannot be mapped for user … through '/etc/subgid'`
  → check step a's `grep "^$USER:" /etc/subgid`;
- `container image 'localhost/open-console:dev' not found; build it with: podman build -t localhost/open-console:dev -f images/console/Containerfile .`
  → step b;
- `console 1 cannot start: port … is busy on the host` → see step c;
- `uhid device missing: '/dev/uhid'` → the host kernel has no `uhid` module;
  report it.

Pair Moonlight (phone or other client on the same LAN) through `ocd`; no
browser or Sunshine password is needed. The command talks to the console's own
Sunshine as `slot` with its generated password file, and never prints the
password, the PIN or certificates.

1. Moonlight should list **`Open Console 1`** automatically on the LAN: `ocd`
   on the PC publishes it through the host's Avahi over D-Bus, and nothing
   from Avahi or D-Bus is mounted into the console. If it does not appear,
   check that `ocd status` says `discovery	announced`, that the PC's Avahi
   daemon is running and that the firewall allows mDNS (`5353/udp`) from the
   LAN; then use the fallback: add the PC manually as `<PC LAN IP>:28989` (the
   base port; not 28990).
2. In Moonlight, add/select the host: it shows a 4-digit PIN. The request is
   now waiting in Sunshine. Check it on the PC:

   ```sh
   ocd console pair 1 --list
   ```

   Each line is `id`, the client's name and address. If it says nothing is
   waiting, Moonlight must show the PIN first (or the request expired: ask
   Moonlight again). If Moonlight closes on tap (known Android quirk),
   force-stop Moonlight and try again. A console is for one device: if it
   already has a paired device, pairing refuses with `console_has_device` and
   names the device(s); it never unpairs automatically. Use `--replace` to pair
   the new device and remove the old one(s), including a previously paired
   device (the daemon cannot prove before the PIN that the request belongs to
   the same client).
3. Submit the PIN shown by Moonlight:

   ```sh
   ocd console pair 1 1234
   ```

   Replace `1234` with the 4 digits from Moonlight. Options: `--name "<device
   name>"` names the device in Sunshine (default: the name Moonlight sent);
   `--request <id>` picks one request when more than one is waiting;
   `--replace` pairs the new device and then removes the device(s) already
   paired to the console (only use it when you mean to replace the current
   device). With two or more waiting and no `--request`, the command refuses
   and lists them; never guess. No waiting request says to ask Moonlight for a
   PIN first. On a console that already has a paired device, pairing without
   `--replace` is refused with exit `1` and a message naming the device(s) and
   the replace option. Only one pairing or unpairing runs at a time per
   console: a second command says `console 1 already has a pairing or
   unpairing in progress` and exits `1` at once (wait for the first, or use
   another console).
4. Expected: `paired device '<name>' with console 1`. Success is confirmed
   only when Sunshine records the new device. A wrong or expired PIN says so
   (ask Moonlight for a new PIN). Before the PIN is posted, an unreadable or
   malformed device list fails closed with the Sunshine error and never posts
   the PIN blindly; if Sunshine has a device record without a readable uuid,
   pair and `ocd console devices` say so and `ocd console unpair 1 --all`
   clears it (a single other device with a valid uuid can still be unpaired
   meanwhile). Once the PIN has been sent, every answer says exactly what
   is known: whether the new device is confirmed paired, which old devices
   were removed, which remain and which are unverified, and points to
   `ocd console devices 1` when something is unverified. A pairing timeout
   says the new device may have been recorded late (check `ocd console
   devices 1`); the old devices stay paired. With `--replace`, after the new
   device is confirmed the command removes the previous device(s) and prints
   `replaced N old device(s): '<name>' (<uuid>), ...`; if the PIN fails, the
   old device stays paired and working. A Sunshine HTTP error on one removal
   does not stop the command from trying the remaining old devices within the
   operation deadline; a timeout on a single removal or a connection error
   that means Sunshine is gone also stops trying the rest. If the operation
   deadline expires while confirming the new device, the answer is
   `pairing_timeout` and says the device may have been recorded. If an old device is known to remain
   (final device list still shows it), the command exits `1` with the exact
   `ocd console unpair 1 <uuid>` command(s) to retry. If old removals are
   unverified (for example the device list becomes unreadable, the console
   stops, the operation deadline expires, or the new device is missing from
   the list afterwards), the command exits `1` and says truthfully that the
   new device was paired (when confirmed) and which old devices remain or are
   unverified (a final device list that is unreadable or only partially
   readable is never taken as clean success); check `ocd console devices 1`
   and never unpair blindly. The CLI exits `0` only when everything is
   confirmed. (`Sunshine
   2026.914.233613` otherwise refuses a certificate stored in two records,
   which appears on the phone as `pairing failed, the client is not
   authorized. Certificate verification failed.` and in the Sunshine log as
   `Client certificate identity is not enabled`; upstream issue #5696, fixed
   by PR #5737 after this version. Replacing a device removes its earlier
   same-certificate record through Sunshine's API too.) Sunshine normally
   answers the PIN within its `ping_timeout` (10 s by default); the command
   waits up to about 30 s and reports a timeout only if Sunshine stops
   answering.
5. Moonlight now lists the host (`Open Console 1`) with the app
   `Open Console`.

Manage paired devices any time (console 1 must be running):

```sh
ocd console devices 1                  # uuid, device name, enabled/disabled
ocd console unpair 1 <device id>       # forget one device
ocd console unpair 1 --all             # forget every device of this console
```

Unpairing affects only this console's Sunshine devices; profiles, games and
saves are untouched. `ocd console pair`/`devices`/`unpair` exit `0` on success
only when every outcome is confirmed (for `--replace`, new device confirmed
and every old one known removed; `1` when anything remains or is unverified);
`2` for a malformed command line or an invalid argument, including a PIN that
is not 4 digits; and `1` with a clear `ocd: ...` message on a failure (console
not running, Sunshine not answering, wrong/expired PIN from Sunshine, a
timeout, a missing/different Sunshine certificate, pairing on a console
that already has a device without `--replace`, or a device list with a
record missing a readable uuid, which `ocd console unpair 1 --all` clears).

**Fallback: the Sunshine web page.** Use this only if the CLI cannot be used.
Read the console's generated web UI password (username `slot`; random 48-hex
string, stored `0600`, never printed in logs, never share it). To keep it off
the screen, copy it to the clipboard with `wl-copy <` and paste it into the
browser password field:

```sh
wl-copy < ~/.local/share/open-console/consoles/1/session/sunshine-web-password
```

If `XDG_DATA_HOME` is set to a non-default path, replace `~/.local/share` with
its value. If `wl-copy` is not available, replace `wl-copy <` with `cat` in the
same command (the password then appears on screen). Open the web UI in a
browser on the PC at **`https://127.0.0.1:28990/`** (not
`https://localhost:28990/`: `localhost` resolves to IPv6 and the console's
network forwards IPv4 only). Accept the self-signed certificate warning and log
in as `slot` with that password. Pair from the PIN page
**`https://127.0.0.1:28990/pin`** after Moonlight shows the PIN. If the web
page says paired but the phone shows the certificate error above (duplicate
record), run `ocd console unpair 1 --all` (or open
**`https://127.0.0.1:28990/troubleshooting`** and click **Unpair All**,
«Desemparejar todo»), then pair once more; `ocd console pair 1 <pin> --replace`
handles this automatically when the new device is replacing the old one. The
web page can still pair a second device behind `ocd`'s back: don't use it for a
second device on the same console.

Connect to the app. Expected: the Open Console launcher in the stream, full
screen on the profile picker (the session launcher is T6d; profiles come from
the slot API, in-use profiles are locked with their console name; the clock
shows the PC's local time because `ocd` passes the host timezone name as `TZ`). With a real
pad the launcher navigates with D-pad/stick, A accepts, B goes back, LB/RB
move by page, and SELECT+START raises the game menu over a running game. The
T6e phone checklist in step f then picks and launches entirely from the
launcher; the terminal commands later in step f remain for administration and
as a fallback. `Failed to create client: Daemon not running` in
the Sunshine log (no Avahi inside the console) is expected and harmless:
discovery is published by `ocd` on the host, not by Sunshine in the slot.

Keep the stream connected for the next step.

## f. Pick a profile, launch a game, check, switch, release, stop

List the installed games (read from the PC's library, read-only):

```sh
ocd games
```

Each line is `source`, `id` and `name`, for example
`steam	332310	LEGO Worlds` or `local	graveyard-keeper	Graveyard Keeper`.

### Non-Steam games added by hand (T9)

Games installed outside Steam are registered by hand. They appear in the
launcher with the Steam games and open through Proton in the profile's
namespaces without a Steam client, account or Steam in the profile. Game
folders and the PC's Proton tools are read-only lower layers; game-folder
writes, the Proton prefix and saves stay in the profile's own layer per game.

Add Graveyard Keeper (adjust the folder name if it differs on the PC; the
folder and executable are validated strictly, canonicalized and must stay
inside the game folder):

```sh
ocd game add graveyard-keeper \
  --name "Graveyard Keeper" \
  --dir "/home/nicolas/Juegos/Graveyard Keeper v1.4" \
  --exe "Graveyard Keeper.exe" \
  --proton GE-Proton11-14
ocd game list
```

The `--proton` tool name is looked up in the PC library `common/` and in the
Steam root's `compatibilitytools.d/` (its `toolmanifest.vdf` names the required
Steam Linux Runtime, for example `require_tool_appid` 4183110 =
`SteamLinuxRuntime_4` in the PC library). Omit `--proton` to let `ocd` pick a
sensible default from what the PC has (`Proton - Experimental`, then the
highest library Proton, then compatibilitytools.d). Optional `--arg <value>`
flags repeat. Add `--no-conhost` only for a game whose console program hangs
under Wine's conhost (for example `cmd.exe /c ...`); it adds
`conhost.exe=d` to `WINEDLLOVERRIDES` for that game only, GUI games should
leave it off. Uses `ocd game remove graveyard-keeper` to unregister it; that
never deletes the game folder, profile prefixes or saves.

Folders in `/etc`, system or XDG runtime directories, or nested inside another
game folder are refused; mounted drives under `/run/media/<user>/...`, `/mnt`
and `/media` are fine (only the runtime/system parts of `/run` are refused). A
game folder may contain `:` or `,` (it is mounted with a quoted Podman
`--mount`). Reusing an id whose profile layer has only the empty folders a pick
created is allowed; if it holds anything else the error says to keep the old
data with a new id or delete that layer directory to discard it. Duplicate
hand-edited ids are all shown unavailable and never mounted. A hand-edited
`[[games]]` mistake is shown as `unavailable` with its reason in `ocd game
list` (and the games API) and can still be removed; entries without a usable id
get a listed `invalid-<n>` handle that `ocd game remove` accepts, and a mistake
never blocks `ocd` or console start. Each console start rechecks the folder and
skips a bad game with a warning while the other games stay available.

Game-folder mounts are fixed when a console starts: if console 1 was already
running before the game was added, restart it so the console can open it:

```sh
ocd console stop 1
ocd console start 1
```

The game list shows the entry; no artwork or text is required (a name alone
looks finished), and a user cover can be placed at
`~/.local/share/open-console/games/local/graveyard-keeper/cover.png` (or
`.jpg`/`.webp`).

To copy the PC's existing prefix for that game into one profile once (for
example profile `a`), on request and without modifying the PC prefix (the
profile must not be in use; release/stop it first, and stop the game on the
PC):

```sh
ocd session release 1              # if a profile is active in console 1
ocd profile import-saves a local graveyard-keeper \
  --from /home/nicolas/.local/share/Steam/steamapps/compatdata/2860818578
ocd profile saves a
```

`--from` is the PC prefix directory (the one containing `pfx`) of the
non-Steam shortcut; on this PC the Graveyard Keeper shortcut prefix is
`2860818578` (identified by its registry/save data). `--from` must contain a
real `pfx` directory; a directory without `pfx`, the `pfx` itself, or HOME is
refused without writing. The import has the same guarantees as for Steam: the
profile is reserved, existing data is refused unless `--replace` (old data
moved aside, never deleted), special files are skipped with warnings,
insufficient space is refused before writing, a failed copy leaves no partial
copy, an empty `compatdata` left by a pick is treated as absent, and the
profile gets the `.steamapps-v2` marker. A game on the PC only blocks the
import when it is really using the prefix (environment, working directory,
executable or open files), not when a path is merely present in a command
line. Local games are run by the named
runner kind `proton`; emulator and native Linux runners stay out of scope for
now.

Profile saves live in `<data dir>/profiles/<id>/lib-upper/compatdata/<appid>` for Steam and `<data dir>/profiles/<id>/lib-upper/local/<game>/compatdata` for local games
with the image's `<id>/.steamapps-v2` marker; the old `<id>/compatdata` and
`<id>/shadercache` directories are no longer used or deleted. Without the
marker, a non-empty `lib-upper` or a non-empty old `<id>/compatdata` or
`<id>/shadercache` is a legacy layer (the same rule as the image; empty old
directories are not legacy), and with the marker present the old directories
are ignored. To copy the PC's prefix for one game (for example
`ocd profile import-saves a steam 332310`), the profile must not have such a
legacy layer (the command refuses with `legacy_profile_layer`);
`ocd profile saves <id>` is read-only and refuses that legacy state too.

Steam tool copies in the profile layer follow the same-side rule (W4): on
picks the image records the PC's tool version under `<id>/.tool-state/` and
keeps a profile's tool copy together with its own profile manifest only while
the PC's installed version is still the one the copy was made over and that
manifest is fully installed with no update half done. When the PC updates a
tool, when an interrupted update left it half done, or for an existing profile
without a record, the next pick drops that tool's profile copy, manifest,
work dir and `downloading/<appid>` leftovers and uses the PC's version again;
only re-downloadable tool files are involved. Games, `compatdata` (saves),
`shadercache` and the PC library are never touched; the first pick after
upgrading drops old tool copies once. No manual step is needed.

Pick profile A in console 1 and launch a game that account owns:

```sh
ocd session pick 1 a
ocd session launch 1 steam 332310
ocd status
```

Expected: `picked profile 'a' for console 1`, then
`launched steam:332310 in console 1`; `ocd status` shows the profile `in_use`,
the console session `active` and an additive `game` line with
`steam 332310 opening` (the slot `GET /session` also carries `game`). In the
stream, Steam starts in the console (Big Picture, already signed in as the
phase-0 account of profile A) and then the game starts; when the image sees
the game processes the state becomes `running`, and it disappears when the
game ends. `session launch` succeeding means the request was handed to Steam
(or queued for a cold Steam), not that the game already rendered; give it a
minute. `opening` never turns into a failure just by waiting; it fails only when
the source or launch is known to have ended before the game ran. Launching a
different game while one is `opening`, `running` or `closing`, or any launch
while a running game is `closing`, is refused with `409 game_running` naming the
open game (the same game while `opening` or `running` keeps today's behaviour;
after a cancelled opening it is a new opening). A Steam `LaunchApp failed`
line for the current action ends the opening with `failed` and the safe message
`the game could not be opened`; Steam's `Install=1` install-script helper is
not counted as the game or as its end, so a long first-time install stays
`opening`.

Close the game (Steam closes with its game; the profile and console stay):

```sh
ocd session close-game 1
```

Expected: `closed steam:332310 in console 1`, and the game ends and Steam
closes completely in the stream (bounded at 60 s while it saves to the cloud)
before the command answers; the session `game` field disappears. The helper
asks each game process to end once, waits up to 10 s and only then forces it.
The launcher shows the real stage (`closing_game` then `closing_client`) while
this happens. Called while the game is still `opening`, it cancels as far as
Steam allows: the image reports `closing_game` and `closing_client`, closes
Steam, and only then answers (the session `game` disappears with end reason
`closed`), reporting `close requested for ...` when the source may still start
it late; if Steam starts it late the image closes it unseen. A game that ends
by itself closes Steam too (`closing_client`) and ends with reason `exited`. Calling
it again after the game ended fails clearly with `no game` (a close just after
the end is `409 no_game`); while a close is in flight another operation is
`409 console_busy`. Games started from Steam's own window (not through Open
Console) are out of scope and are not tracked or closed by this command.

Check:

- **Gamepad:** connect the Moonlight on-screen gamepad (or a controller on the
  client) and use it in Steam and in the game. The PC desktop must not react:
  no movement, no clicks, no controller input.
- **Sound:** game audio must come out on the Moonlight client, not on the PC.
  Audio playing on the PC desktop must keep playing on the PC.
- **Desktop untouched:** no window appears on the PC desktop, the PC screen,
  keyboard, mouse and audio stay as they were. The real library is mounted
  read-only into the console, so no file in `~/.local/share/Steam/steamapps`
  changes.

Daemon restart (the unit property):

```sh
systemctl --user restart ocd.service
podman ps --filter label=open-console.console=1 --format '{{.Names}} {{.Status}}'
ocd status
```

Expected: the stream keeps playing, `open-console-1` is still `Up`, and after
the restart `ocd status` shows console 1 still running with the same session
and the same `game` state (`opening`, `running` or `closing`). A restarted
daemon rebuilds its state from the running container, including the game
tracked by the console's watcher; the console is never killed with the unit.

Opening a game from the launcher (T6e phone checklist, real pad and real Steam):

1. **Moonlight finds the console by itself (L62).** With console 1 running,
   open Moonlight *without* deleting any saved PC entry: **Open Console 1**
   (or the console's name) must appear on the LAN by itself; open its
   `Open Console` app. If the entry was deleted or pairing is repeated, use
   `ocd console pair 1 <pin> --replace` from step e, which removes the older
   device/duplicate record after confirming the new one; if you used the web
   page fallback, run `ocd console unpair 1 --all` first. If it does not
   appear, report it and fall back to adding `<PC LAN IP>:28989`.
2. **Profile picker.** The stream shows the launcher full screen on
   «¿Quién juega?» with the profiles (round avatars, PC local time). A profile
   in use on another console shows «En uso en <nombre>» and cannot be picked.
   Move with the D-pad/left stick or LB/RB; A picks a free profile, B does
   nothing. Pick profile A: its game row appears at once while Steam starts
   in the background (the list must not wait for Steam).
3. **Opening without touching the pad (timing).** As soon as the game row
   appears after picking, focus a game and press A once, then do not touch
   the pad until the game is on screen. Time it from A until the game appears
   (or note the seconds in «Lleva N s» on «Abriendo <name>…»). While opening,
   the launcher stays seen on top with «Abriendo <name>…», «Volver a los
   juegos» and «Ver qué está pasando»; the default focus is the harmless «Ver
   qué está pasando» and A/B are ignored during the first 2.5 s after the
   screen appears (a held or repeated launching press never cancels). Steam's
   window keeps the seat focus behind the launcher so its UI loads and answers
   steps; when Steam needs an answer the launcher hides to show its window, and
   SELECT+START brings the opening screen back. It gives way by itself only
   when the game's own window appears after the game is running, or when Steam
   needs an answer. If Steam logs a launch failure, the launcher shows «No se
   pudo abrir el juego» / «No se pudo abrir el juego. Inténtalo de nuevo en un
   momento.» with «Reintentar». Report whether the game opened by itself and
   the time.
4. **Pad, rumble and event nodes only (L86).** In Steam's window and in the
   game confirm the on-screen pad is seen (D-pad/stick, A/B, etc.) and that
   rumble works in the game. The console exposes no `/dev/hidraw*`: the pad
   reaches Steam and the game only through its event node (an Xbox One pad
   needs only that). If Steam needs an answer while opening, the launcher
   hides and the source window comes forward (the opening screen also carries
   «El juego necesita una respuesta para continuar.»); answer it with the pad,
   and SELECT+START / the answer brings the launcher back.
5. **SELECT+START menu, resume, pad still works.** In the game press
   SELECT+START on the on-screen pad: the launcher comes over the game with
   «Juego en curso» and «Seguir jugando» / «Cerrar juego» / «Cambiar perfil».
   Choose «Seguir jugando» (or press B): the game returns and the pad still
   works in the game, including rumble. SELECT+START always brings the
   launcher back.
6. **Close the game with confirmation.** From the menu choose «Cerrar juego»:
   the dialog «¿Cerrar juego?» opens with «Cancelar» focused. A single A on
   «Cerrar juego» must not close the game: move left/right between «Cancelar»
   and «Sí, cerrar juego». Try «Cancelar» (or B) first and confirm the game
   is still running; then choose «Cerrar juego» → move to «Sí, cerrar juego»
   → A. The launcher shows «Cerrando <name>…» (closing the game, then the
   client) and returns to the games row only once Steam is gone; the profile
   stays active.
7. **Opening touching the pad (timing) and pad isolation.** Press B on the
   games row to leave the profile (it stops Steam and returns to the picker),
   pick the same profile again and launch the same game at once as soon as its
   row appears, touching/moving the pad as soon as «Abriendo <name>…» appears;
   time it the same way. While the launcher is in front the pad must not move
   Steam's window or menu behind it. Report the time and whether the game
   opened.
8. **Change profile.** With a game running, press SELECT+START and choose
   «Cambiar perfil»: the dialog «¿Cambiar de perfil?» opens («Cancelar»
   focused, confirm «Cambiar perfil»). Confirm: the launcher shows «Cerrando
   el perfil…», closes the game and profile, and returns to «¿Quién juega?».
   Pick profile B: its game row appears, and Steam starts for B when a game
   is launched. (From the games row, B alone leaves the profile with no game
   running and no confirmation.)
9. **Waiting view for a running game without a window.** Whenever a game is
   running but the launcher is in front with no eligible game window (its
   window has not appeared yet, or a popup closed over it, or the window was
   already there before), the screen must show «Juego en marcha» / «<name>
   está en marcha» (or «El juego está en marcha») / «El juego ya está
   abierto, pero su ventana todavía no ha aparecido. Cuando aparezca, se
   mostrará sola en pantalla.», with «Ver qué está pasando» only when an
   existing source/game window can be shown and «Abrir menú» (focused if it
   is the only button); hints show SELECT+START «Menú del juego». A chooses
   the focused button and B does nothing there: A and B never close or cancel
   the running game; closing is only through the menu. Report if the waiting
   view stays although the game window is visible or was there (and whether
   «Ver qué está pasando» brings it back).
10. **Cancel an opening (when it happens).** On «Abriendo <name>…» the
    default focus is «Ver qué está pasando»; A and B do nothing during the
    first 2.5 s (so a second A shortly after launching does not cancel). After
    that time, move focus to «Volver a los juegos» and press A, or press B;
    the opening cancels and the launcher returns to the games row. Changing
    profile stops the profile cleanly and a later launch starts Steam again.

Steam opens only when its game is launched and closes completely when the
game ends, so both openings are genuinely cold; there is no background
preparation to configure. Old config files with `[prepare]` or a profile
`prepare` key still load (the keys are ignored with one warning and the file
is not rewritten).

Switch profile (release, then pick; the stream and Sunshine stay up):

```sh
ocd session release 1
ocd session pick 1 b
ocd session launch 1 steam 332310
```

Expected: `released console 1` (Steam is asked to shut down, up to 20 s; any
open game is closed and cleared first, in `opening`, `running` or `closing`),
`picked profile 'b' for console 1`, then the launch line. In the stream Steam
from profile A disappears and profile B's Steam appears when launched. Picking
while another profile is still active fails with
`ocd: console 1 already has a session; release it first`: release first (the
launcher's «Cambiar perfil» does this in the console; see the T6e checklist
above). If profile B does not own the game, Steam will not launch it (licences
are per account); launch a game B owns.

Stop:

```sh
ocd session release 1
ocd console stop 1
podman ps --filter label=open-console.console=1
```

Expected: `released console 1`, `stopped console 1`, and Podman lists nothing:
the container `open-console-1` is removed. `ocd status` shows console 1
`stopped`; release and console stop keep working in every game state and
clear the game.

## g. Desktop app: build, install and start with the PC (T9, S5)

The desktop app is installed as `~/.local/bin/open-console-desktop` (a release
build with the page embedded), enabled with the systemd user unit
`packaging/systemd/open-console-desktop.service` (tied to
`graphical-session.target`) and started from the menu entry
`packaging/applications/io.github.nicolasmunozc.open-console.desktop` with the
icon from `desktop/shell/icons/`. The app unit `Wants=` and `After=`
`ocd.service`, so starting the app brings the network service up; stopping or
closing the app never stops `ocd` or a console. Closing the window exits the
app cleanly (the unit does not restart it); only a crash restarts it, with a
start limit. The menu entry's id and icon are the GTK application id
(`io.github.nicolasmunozc.open-console`), but its `StartupWMClass` is
`open-console-desktop`, the window class the app really gets: GTK 3 uses the
program name as the Wayland app id (tao sets no window role), which is what
`hyprctl clients` shows. That `StartupWMClass` is what lets the desktop
associate the window with the entry and its icon. The unit deliberately has no
sandbox/hardening directives: in a systemd user manager `Protect*`, `Private*`,
`RestrictNamespaces` and similar options put the service in a user namespace
that maps only the user's uid (setuid `pkexec` cannot become root there), while
`RestrictRealtime`, `LockPersonality` and `NoNewPrivileges` imply
`NoNewPrivs=1` (so `pkexec` refuses to run). «Abrir el firewall» runs `pkexec`,
so those options must stay out.

Prerequisites for this step (same as `desktop/README.md`): Node `^22.12` (or
`>=24`), `npm`, Rust, and the WebKitGTK 2.54 / GTK 3 development packages for
the Tauri shell.

Build the page first (the release binary embeds `desktop/page/dist`; there is
no `devUrl`, so the app never looks for a Vite dev server), then build the
release shell:

```sh
cd desktop/page
npm ci
npm run build
cd ../..
cargo build --release --manifest-path desktop/shell/Cargo.toml --locked
```

Install the binary, the unit, the menu entry and the icon (the `ocd` service
from step b must already be installed):

```sh
install -Dm755 desktop/shell/target/release/open-console-desktop ~/.local/bin/open-console-desktop
install -Dm644 packaging/systemd/open-console-desktop.service ~/.config/systemd/user/open-console-desktop.service
install -Dm644 packaging/applications/io.github.nicolasmunozc.open-console.desktop ~/.local/share/applications/io.github.nicolasmunozc.open-console.desktop
install -Dm644 desktop/shell/icons/io.github.nicolasmunozc.open-console.svg ~/.local/share/icons/hicolor/scalable/apps/io.github.nicolasmunozc.open-console.svg
systemctl --user daemon-reload
systemd-analyze --user verify ~/.config/systemd/user/open-console-desktop.service
systemctl --user enable --now open-console-desktop.service
```

Check the first start:

```sh
systemctl --user is-active open-console-desktop.service
systemctl --user is-active ocd.service
~/.local/bin/ocd status
pgrep -ax open-console-de
```

Expected: both units `active`, `ocd status` says `ready	yes`, one app process
and the Open Console window open. The kernel cuts process names at 15
characters, so the app's name is `open-console-de`; `pgrep -ax` matches that
exact name and never matches the shell, `pgrep` itself or an editor that has
the path in its arguments. Starting the app again (from the menu or with
`~/.local/bin/open-console-desktop`) must return immediately and not open a
second window; under Hyprland the existing window may only be marked urgent
depending on `misc:focus_on_activate`. If `ocd` is not ready yet when the app
starts, the window shows «El servicio está parado» (with the doctor button,
which uses `ocd doctor --json`) and connects by itself as soon as `ocd` answers;
no manual restart is needed.

Closing the window must leave `ocd` and any running console alive; check:

```sh
systemctl --user is-active open-console-desktop.service
systemctl --user is-active ocd.service
```

After closing the window the app unit is `inactive` (clean exit) while
`ocd.service` is still `active`. `systemctl --user stop open-console-desktop.service`
also leaves `ocd.service` active.

Check that the installed unit has none of the pkexec-breaking options (the
first command must print nothing) and, if you want to see the mechanism, show
the uid-only user namespace that a `Protect*` option creates:

```sh
grep -E '^(Protect|Private|Restrict|Lock|SystemCall|MemoryDeny|NoNewPrivileges|DynamicUser|Read.*Paths|Inaccessible|Bind|Temporary|Capability|RootDirectory|RootImage|Mount)' ~/.config/systemd/user/open-console-desktop.service
systemd-run --user --wait --pipe --collect -p ProtectSystem=full /bin/sh -c 'cat /proc/self/uid_map'
```

On this PC Hyprland runs under uwsm, which activates
`graphical-session.target`; this is the supported way and the unit is pulled
in automatically. Do not start `graphical-session.target` by hand: the target
has `RefuseManualStart=yes` and systemd refuses the command.

For Hyprland without uwsm, or any other session that does not activate
`graphical-session.target`, the unit is never pulled in. Do not enable it;
start the app from the session's own autostart instead and disable the unit so
it does not start twice if the target ever appears:

```sh
systemctl --user disable --now open-console-desktop.service
```

For Hyprland, add this line to the Hyprland config (the app must be started
with its full path; adjust the user name if it is not `nicolas`):

```text
exec-once = /home/nicolas/.local/bin/open-console-desktop
```

For other sessions, install the menu entry as an XDG autostart entry:

```sh
install -Dm644 packaging/applications/io.github.nicolasmunozc.open-console.desktop ~/.config/autostart/io.github.nicolasmunozc.open-console.desktop
```

The difference: with the unit enabled under `graphical-session.target`, systemd
starts the app when the target activates, orders it after `ocd.service`,
restarts it on a crash (`Restart=on-failure` with the start limit) and
`systemctl --user status open-console-desktop.service` tracks it. Started from
the session's own autostart, the app runs outside systemd: the unit stays
`inactive`, systemd does not restart it on a crash or pull in `ocd.service`
through `Wants=` (though `ocd.service` is already enabled with
`default.target` from step b), and closing the window simply exits the app.

### Update, rollback and uninstall

In short, for this version the update order is: install the new `ocd` binary,
run `systemctl --user restart ocd.service`, install the app, install the menu
entry.

When updating more than the app, update `ocd` and the console image first,
following "Updating an existing install" in step b: stop each running console
(`ocd console stop <n>`), rebuild the image and `ocd`, install the new binary,
restart `ocd.service` and start the consoles again. Running consoles keep the
old image until they are stopped and started. Then update the app here; the
app restart never stops `ocd` or a console.

An app opened from the menu runs outside the unit, so `systemctl --user
restart open-console-desktop.service` would start a second copy that only shows
the old window and exits, leaving the old binary running. Close the running app
first, install the new files, then start the unit. The kernel cuts process
names at 15 characters, so the process is `open-console-de`; `pkill -x
open-console-de` matches that exact name (never an editor or the shell) and
closes both a copy started by the unit and one opened from the menu. `install`
replaces `~/.local/bin/open-console-desktop` (the old process keeps the old
file until it exits), so the old app must be gone before starting the new
build. From the repository root:

```sh
cp ~/.local/bin/open-console-desktop ~/.local/bin/open-console-desktop.prev
systemctl --user stop open-console-desktop.service
pkill -x open-console-de
cd desktop/page
npm ci
npm run build
cd ../..
cargo build --release --manifest-path desktop/shell/Cargo.toml --locked
install -Dm755 desktop/shell/target/release/open-console-desktop ~/.local/bin/open-console-desktop
install -Dm644 packaging/systemd/open-console-desktop.service ~/.config/systemd/user/open-console-desktop.service
install -Dm644 packaging/applications/io.github.nicolasmunozc.open-console.desktop ~/.local/share/applications/io.github.nicolasmunozc.open-console.desktop
install -Dm644 desktop/shell/icons/io.github.nicolasmunozc.open-console.svg ~/.local/share/icons/hicolor/scalable/apps/io.github.nicolasmunozc.open-console.svg
systemctl --user daemon-reload
systemctl --user start open-console-desktop.service
```

Roll back to the previous binary:

```sh
systemctl --user stop open-console-desktop.service
pkill -x open-console-de
install -Dm755 ~/.local/bin/open-console-desktop.prev ~/.local/bin/open-console-desktop
systemctl --user start open-console-desktop.service
```

Uninstall the app only (the `ocd` service and running consoles stay):

```sh
systemctl --user disable --now open-console-desktop.service
pkill -x open-console-de
rm ~/.config/systemd/user/open-console-desktop.service
rm -f ~/.config/autostart/io.github.nicolasmunozc.open-console.desktop
rm ~/.local/share/applications/io.github.nicolasmunozc.open-console.desktop
rm ~/.local/share/icons/hicolor/scalable/apps/io.github.nicolasmunozc.open-console.svg
rm ~/.local/bin/open-console-desktop
rm -f ~/.local/bin/open-console-desktop.prev
systemctl --user daemon-reload
```

If you used the Hyprland `exec-once` alternative instead of the unit, also
remove that line from the Hyprland config.

### Check after a reboot or relogin

After a real reboot or logging out and back in on the Hyprland session:

```sh
systemctl --user is-active graphical-session.target
systemctl --user is-active open-console-desktop.service
systemctl --user is-active ocd.service
~/.local/bin/ocd status
pgrep -ax open-console-de
```

Expected: the graphical session target is `active`, the app unit and
`ocd.service` are `active`, `ocd status` says `ready	yes`, and the Open Console
window is already open without starting anything by hand. The second launch
check above must still focus the existing window. If the unit is inactive or
failed, inspect:

```sh
systemctl --user status open-console-desktop.service --no-pager
journalctl --user -u open-console-desktop.service -n 50 --no-pager
```

## h. What to report back

Send back, in your own words (results, not files):

1. Step a: `getent group oc-console-1 … oc-console-8` and `cmp` result; whether
   the spike rule was kept.
2. Step b: `ocd --version`; `systemctl --user status ocd.service` state;
   `ocd status` output after enabling the unit.
3. Step c: output of `ocd profile list` and `ocd console list`; any message from
   `profile add` or `console add`.
4. Step d: helper and policy installed; output of `ocd console firewall 1
   status` (or the manual ufw rules if you used the fallback) and whether an
   old 49289 rule was found and removed (no screenshots with your IP).
5. Step e: `ocd console start 1` result; did Moonlight list the console by
   itself without deleting the old PC entry (L62)? did `ocd console pair`
   pair (and, with `--replace`, list the old device it replaced)? stream video
   worked (and its quality/latency impression)?
6. Step f (T6e checklist): which profile(s) and game(s); the two opening times
   (each after picking the same profile and launching the same game at once,
   without touching the pad and then touching it as soon as «Abriendo …»
   appears) and whether each opened the game; whether the pad moved Steam
   behind the launcher; did Steam and the game see the pad and did rumble
   work (event node only, no hidraw); did «El juego necesita una respuesta
   para continuar.» / the source window appear if Steam needed an answer; did
   SELECT+START open the menu, «Seguir jugando» resume, and the pad still
   work after closing the menu; did «Cerrar juego» require the confirmation
   («Cancelar» default, «Sí, cerrar juego» to confirm) and leave Steam/profile
   open; did «Cambiar perfil» confirm and return to the picker for the other
   profile; did the waiting view show «Juego en marcha» / «<name> está en
   marcha» / its body text and buttons, and did A/B never close or cancel
   there; did it stay although the game window was visible or was there?
   cancel-opening result? sound on the client and PC desktop audio untouched?
   desktop unaffected? daemon restart kept the stream? profile switch worked?
   stop removed the container?
7. Step g (desktop app): after relogin, is the app open, are the app unit and
   `ocd.service` active and does `ocd status` say ready? Does a second launch
   focus the existing window? Does closing the window or stopping the app
   leave `ocd` and running consoles alive?
8. Anything that looked wrong, with the exact command and the exact message.

Never send: the Sunshine web password, the pairing PIN, your LAN IP or device
names, SteamIDs or account names, or your `config.toml`.

When something fails, run these and send only what is needed (redact first):

```sh
ocd status
ocd console recheck 1
systemctl --user status ocd.service --no-pager
journalctl --user -u ocd.service -n 100 --no-pager
podman ps -a --filter label=open-console.console=1
podman logs --tail 80 open-console-1
ls -l ~/.local/share/open-console/consoles/1/session/logs/
tail -n 60 ~/.local/share/open-console/consoles/1/session/logs/sunshine.log
podman exec -u 0 open-console-1 cat /run/oc-ctl/profile.log
```

If `XDG_DATA_HOME` is set to a non-default path, replace `~/.local/share` in
the two log lines with its value.

- `podman logs` shows the console's own startup/session lines and the profile
  helper's lines; it is lost when the container is removed, so capture it
  before `ocd console stop 1`.
- The session logs (`sunshine.log`, `labwc.log`, `pipewire*.log`) are under
  `session/logs/` in the console's state directory.
- Steam logs inside a profile home (`…/home/.local/state/open-console/steam.log`
  and `…/home/.local/share/Steam/logs/`) can contain your SteamID and account
  name: read them on the PC, but redact those and any IP before sharing.
- Never print or paste the contents of
  `consoles/1/session/sunshine-web-password`.
- A `legacy_profile_layer` error on `ocd profile import-saves` or
  `ocd profile saves` means `<data>/profiles/<id>` has a non-empty `lib-upper`,
  or a non-empty old `<id>/compatdata` or `<id>/shadercache`, but no
  `.steamapps-v2` marker: archive those old directories before using the
  profile (empty old directories are not legacy). `ocd` never deletes existing
  old `<id>/compatdata` or `<id>/shadercache` directories.
