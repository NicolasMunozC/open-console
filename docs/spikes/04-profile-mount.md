# Spike 04 (phase 1): mount a profile into a running slot

Date: 2026-12-13 (UTC) · Task: `odd/tasks/phase-1-remote-session.md` T1 (S3, S8) · Scripts: `spikes/04-profile-mount/` · ADR: `docs/adr/0002-profile-mount.md`

(Not to be confused with the phase-0 `docs/spikes/04-moonlight-client.md`.)

## Result

S3 holds in one running slot. The slot starts with Sunshine, labwc, private PipeWire and the input broker, and **no profile** mounted. A host command (`./run.sh pick p <profile>`, the stand-in for `ocd`) then mounts a profile's HOME and a per-profile library overlay, and starts that profile's processes as the player. It does this **inside the same container**. Switching from profile x to profile y kept the Sunshine, labwc, Xwayland and PipeWire PIDs. A Moonlight client streaming from the slot stayed connected through every switch (one Sunshine session, no disconnect). Every failure case exited non-zero and started no profile process.

Two mechanisms were built and compared:

- **a (recommended): per-profile child mount namespace + pid namespace.** The in-container root creates it from the slot's root namespace.
- **b: `open_tree`/`fsmount` + `move_mount` into the existing session namespace.**

Both work. **a** isolates much better. The profile processes see only their own processes, a private `/tmp` and `/dev/shm`, and no slot state. With **b**, profile y saw files that profile x left in `/tmp` and `/dev/shm`, and could read Sunshine's private key (see "Comparison").

S8: the fake library (lower layer) was unchanged after all runs: same mtime, size and sha256. Writes from x and y went to their own upper dirs. The desktop was not touched: no Steam ran, the pads were the T3 tagged uhid pads of slot p, and Hyprland was not involved.

## Setup

Image `localhost/open-console-profile:spike`, `FROM localhost/open-console-input:spike` (T3). It reuses T3's broker, `oc-devtag.so`, `oc-xkeylog` and `oc-input-probe`, and does not modify `spikes/03`. No Steam runs and no game is used. The stand-in profile processes are an X11 window, a silent PipeWire stream and a gamepad watcher.

| File | Purpose |
| --- | --- |
| `Containerfile` | Adds the scripts below and creates `/library/steamapps`, `/run/oc-profiles`, `/run/oc-library` and `/var/lib/oc-slot` |
| `root-entrypoint.sh` | Slot root (root of the user namespace) in the container's first mount namespace **R**. It mounts an empty tmpfs on `/home/player` (the neutral HOME), makes `/dev` shared and starts the T3 broker. It then creates the **session namespace P** (`unshare --mount --propagation slave`), detaches `/run/oc-host-dev`, `/run/oc-profiles` and `/run/oc-library` there (fail closed), and pins P at `/run/oc-ctl/session.mnt`. Finally it drops to uid 1000 (`setpriv … --inh-caps=-all --bounding-set=-all --no-new-privs`) and starts the session |
| `session.sh` | The session: private D-Bus and supervised PipeWire/WirePlumber/pipewire-pulse, headless labwc (Xwayland `:0`), then `exec sunshine`. `HOME=/var/lib/oc-slot` (slot state: Sunshine config, pairing, logs), never a profile HOME |
| `oc-profile` | In-container root tool (`pick <name> [a\|b]`, `stop`, `status`), run with `podman exec -u 0`. Because of `podman run --init`, catatonit is PID 1 in R, so `podman exec` lands in R |
| `profile-setup-a.sh` | Mechanism a: builds the profile view in the new mount and pid namespace, checks it, then drops to the player |
| `oc-mvmount.py` | Mechanism b: `open_tree(OPEN_TREE_CLONE)` or `fsopen("overlay")`/`fsconfig`/`fsmount` in R, then `setns` into P and `move_mount`. Uses Python `ctypes`, x86_64 syscall numbers |
| `profile-session.sh` | Stand-in profile processes (uid 1000). It writes its own view to `~/.oc-profile/view.txt` (id, caps, visible dirs, `/proc/self/mountinfo`). It runs `oc-xkeylog` on `:0` and loops a silent `pw-cat` into the slot's PipeWire. Once per second it opens every `/dev/input/event*` and `/dev/hidraw*` node (`pads.txt`) |
| `run.sh` | `build`, `init`, `up p`, `down p`, `pick p <profile> [a\|b]`, `stop p`, `status p`, `view p`, `pad p [s]` (one uhid pad tagged `@oc-probe-p`), `lower`, and the optional Moonlight probe client (`client p`, `client-stream p`, `client-down`) |
| `evidence.sh` | The full run below. It writes `spikes/.state/profile-mount/evidence.txt` |

Slot: probe slot p (`oc-probe-p`, base port 49189, slot group 2003 = host `oc-probe-p`, so the installed T3/T6 udev rule gives the pads to this slot). `podman run --init --userns=keep-id --user 0 --security-opt no-new-privileges --cap-add SYS_ADMIN --device /dev/uhid --network=pasta`, plus these mounts:

| Host (`spikes/.state/profile-mount/`) | In the container (R only) | Who sees it |
| --- | --- | --- |
| `/dev` (ro) | `/run/oc-host-dev` | broker only |
| `profiles/` (`x/`, `y/`: `home/`, `lib-upper/`, `lib-work/`) | `/run/oc-profiles` | root in R only |
| `library/` (ro): fake library, `appmanifest_100.acf` + `common/FakeGame/game.bin` (1 MiB random). **Not** the real Steam library | `/run/oc-library` | root in R only (overlay lower) |
| `slot-p/` | `/var/lib/oc-slot` | session (Sunshine state); detached in mechanism a profiles |

`SEED_PAIRING=1 ./run.sh init` copies (never writes) slot p's T3 Sunshine identity and the T3 probe client's state. The already paired probe client can then stream from the new slot.

Commands (from `spikes/04-profile-mount/`): `./run.sh build && SEED_PAIRING=1 ./run.sh init && ./run.sh up p && CLIENT=1 ./evidence.sh`, then `./run.sh client-down; ./run.sh down p`.

## Namespaces

```text
R   container mount ns (catatonit PID 1, podman exec, broker, oc-profile)
│   /run/oc-host-dev /run/oc-profiles /run/oc-library /var/lib/oc-slot, /dev shared
├── P   session (slave of R): labwc, Xwayland, PipeWire, Sunshine  [uid 1000, CapBnd 0, NNP]
│       privileged views detached; /home/player = empty tmpfs
│       └── (b) profile: own pid ns only; HOME + overlay moved INTO P
└── (a) profile mount ns (slave of R) + own pid ns + own /proc   [uid 1000, CapBnd 0, NNP]
        /home/player = bind of profiles/<name>/home, /library/steamapps = overlay,
        private /tmp (+ the session's X11 and runtime-dir sockets) and /dev/shm,
        privileged views and /var/lib/oc-slot detached
```

**How the broker's pads reach the profile:**

- **(a)** The broker binds the slot's tagged nodes onto files in R's `/dev`, which is a **shared** mount. The profile namespace is created from R with `--propagation slave`, so its `/dev` is a slave of that peer group and receives every later bind and unbind. P receives them the same way.
- **(b)** The profile processes run in P, which already receives the binds as a slave of R.

In both cases the pad nodes are owned by `root:oc-probe-p 0660` (host udev rule), and the profile processes carry the slot group 2003.

How X11 and PipeWire reach the profile:

- Xwayland listens on the abstract socket `@/tmp/.X11-unix/X0`, which belongs to the network namespace and is shared by the whole slot, and on the path `/tmp/.X11-unix/X0`.
- PipeWire, pulse and Wayland sockets are in `/tmp/xdg-player`.
- In (a), the private `/tmp` is a fresh tmpfs. It carries bind mounts of the session's `/tmp/.X11-unix` and `/tmp/xdg-player`.

## Evidence (observed)

Run `CLIENT=1 ./evidence.sh` against a fresh `./run.sh up p` (full log in `spikes/.state/profile-mount/evidence.txt`). Session PIDs throughout: `sunshine=65 labwc=301 Xwayland=507 pipewire=152`.

### 1. Slot up, no profile

| Check | Observed |
| --- | --- |
| `./run.sh status p` | `sunshine 65`, `labwc 301`, `Xwayland 507`, `pipewire 152`, `wireplumber 241`, `broker 64`, `session mnt ns: mnt:[4026533010] root(R) mnt ns: mnt:[4026533004]`, `active: none` |
| P's view (`nsenter --mount=/run/oc-ctl/session.mnt`) | `/home/player: oc-neutral-home tmpfs, 0 entries`; `/run/oc-profiles`, `/run/oc-library`, `/run/oc-host-dev`: `0 entries`; privileged mounts in P's mountinfo: `0` |
| Session privileges | `sunshine` and `labwc`: `Uid 1000`, `CapBnd 0000000000000000`, `NoNewPrivs 1` |
| Pad | `./run.sh pad p 900` → `[broker] + /dev/input/event20 (13:84)`, `[broker] + /dev/hidraw7 (243:7)` |
| Stream | Probe Moonlight client: `New streaming session started [active sessions: 1]`, `CLIENT CONNECTED` (03:10:19) |

### 2. `./run.sh pick p x a` (mechanism a)

| Check | Observed |
| --- | --- |
| Host command | `[oc-profile] profile x running (mech a): init pid 11955 (NSpid: 11955 1)`, rc 0 (the profile session is PID 1 of its own pid namespace) |
| Profile processes (`status`) | `oc-profile-session` (init), `oc-xkeylog`, `pw-cat …`, the watcher: all `uid=1000 nnp=1 capbnd=0000000000000000` |
| Their own view (`view.txt`) | `groups=…,2003`; `CapInh/Prm/Eff/Amb 0`; `NoNewPrivs 1`; `HOME listing: .oc-profile IDENTITY profile-x.txt`; `ls /run/oc-profiles:` (empty), `/run/oc-library:` (empty), `/run/oc-host-dev:` (empty), `/var/lib/oc-slot:` (empty); `/run/oc-ctl: Permission denied` (0700 root); `visible pids: 4`; `/proc/kcore: character special file` (mask kept); `/proc/sys: ro` |
| Mountinfo (profile view) | `…/profile-mount/profiles/x/home /home/player btrfs`; `/ /library/steamapps overlay oc-lib-x`; `/ /tmp tmpfs oc-profile-tmp` with `/tmp/.X11-unix` and `/tmp/xdg-player` bound in; `/ /dev/shm tmpfs oc-profile-shm`; `/input/event20 /dev/input/event20 devtmpfs`, `/hidraw7 /dev/hidraw7 devtmpfs`. No line for `oc-host-dev`, `oc-profiles`, `oc-library` or `profiles/y` |
| X11 | `xkeylog: window mapped on :0`, `xkeylog: FocusIn` |
| PipeWire | `pw-cli ls Node` in the session: `node.name = "pw-cat"` `Stream/Output/Audio`, next to `sink-sunshine-stereo` and Sunshine's `sunshine` capture stream |
| Gamepad | `pads.txt`: `open /dev/input/event20 ok`, `open /dev/hidraw7 ok` |
| Hot-plug | First run: a pad created **after** `pick` (`[broker] + /dev/input/event23`, `+ /dev/hidraw8`) showed up in profile x within 1 s: `open /dev/input/event23 ok`, `open /dev/hidraw8 ok` |
| Library | `library: appmanifest_100.acf common written-by-x.txt`; `written-by-x.txt` is in `profiles/x/lib-upper/` |

### 3. Switch `./run.sh pick p y a`

| Check | Observed |
| --- | --- |
| Host command | `stopping profile x (mech a, …)`, `profile x stopped`, `profile y running (mech a)`, rc 0 |
| Stream not restarted | Session PIDs before and after are identical (`session PIDs unchanged`). The slot's loopback carried `78186 bytes` in the 480 ms of the switch (Sunshine → client). At the end: still `[active sessions: 1]`, `CLIENT DISCONNECTED` count `0`, client process alive, loopback +828 KB in 5 s |
| Nothing of x in y | y's view: `HOME listing: .oc-profile IDENTITY profile-y.txt`; `/tmp: .X11-unix xdg-player  /dev/shm:` (empty); `'/profiles/x' in y's mountinfo: 0`; `left-by-x` markers: `0`; overlay `oc-lib-y` |
| x unmounted | `oc-lib-x overlay mounted anywhere in the slot (R or P): R=0 P=0`. x's mount namespace had only x's processes and the root `unshare` parent as members, so it was freed with its mounts once they exited. `profile pids` after stop: `[]` |

Mount namespace inode numbers are reused after a namespace is freed: x and y showed the same `mnt:[…]` number one after the other. Separation is shown by the mountinfo content, not by the number.

### 4. Fail closed

Mechanism a, each step forced to fail (`OC_FAULT=<step> ./run.sh pick p x a`). Every case printed `[profile-a] injected failure at step '<step>'` and `profile x setup failed (rc 1); no profile process started`, and returned **rc 4** with `profile pids: []`:

| Step | `proc` | `tmp` | `home` | `library` | `detach` | `drop` |
| --- | --- | --- | --- | --- | --- | --- |
| rc / profile pids | 4 / [] | 4 / [] | 4 / [] | 4 / [] | 4 / [] | 4 / [] |

Real kernel and validation errors:

| Case | Observed |
| --- | --- |
| Profile `bad`, `lib-work -> lib-upper/work` (overlay rejects a workdir inside the upperdir), mech a | `mount: /library/steamapps: wrong fs type, bad option, bad superblock on oc-lib-bad…`, `[profile-a] library overlay failed`, rc 4, profile pids `[]` |
| Same, mech b | `[oc-mvmount] fsconfig create: Invalid argument (errno 22)`, `library overlay into the session ns failed (HOME rolled back)`, rc 4, P's `/home/player` mounts: only the neutral tmpfs |
| Unknown profile `nosuch` | `profile 'nosuch' has no home/, lib-upper/ or lib-work/ in the profile store`, rc 3 |
| Mech b, `OC_FAULT=home` / `library` | rc 4, profile pids `[]`, P's `/home/player`: neutral tmpfs only (HOME rolled back after the library failure) |
| Untracked process in a nested pid ns (a root `unshare --pid sleep`) | `untracked profile processes alive: 21356 ; refusing`, rc 5 |
| Stray tmpfs on `/home/player` in P | `session namespace has 2 mounts on /home/player + /library/steamapps (expected only the neutral HOME); refusing`, rc 5 |

`pick` stops the active profile first, so a failed `pick` leaves the slot with no profile (the session stays up).

### 5. Library overlay per profile (S8 mechanism)

- Lower = `/run/oc-library` (read-only bind of the fake library). Upper and work = `profiles/<name>/lib-upper` and `lib-work`. Option `userxattr` (overlay inside the user namespace).
- a: `mount -t overlay` inside the profile namespace. The lower bind is then detached from the profile's view, and the overlay keeps its own reference.
- b: `fsopen`/`fsmount` in R (never attached there), then `move_mount` into P.
- `./run.sh lower` before and after every run, both mechanisms: identical `1797130817 1048576 ./common/FakeGame/game.bin`, `1797130817 49 ./appmanifest_100.acf`, sha256 `28760dae…f021` and `5928b58f…e50a` → `lower layer unchanged (mtime, size, sha256)`. Uppers: `x=written-by-x.txt`, `y=written-by-y.txt`.

### Mechanism b run (same slot, same session PIDs)

- `pick p x b` and `pick p y b`: rc 0. HOME, overlay, X11 (`window mapped on :0`) and pads (`open /dev/input/event20 ok`) work as in a.
- P's mountinfo while y is active: `/home/player` = neutral tmpfs + `profiles/y/home`; `/library/steamapps` = one overlay. x's mounts were unmounted (non-lazy `umount` in P after x's processes died).
- Seen by y with b: `/tmp: .ICE-unix .X0-lock .X11-unix .XIM-unix .font-unix dbus-… left-by-x xdg-player  /dev/shm: left-by-x`, `ls /var/lib/oc-slot: .cache .config .local .nv logs`, `visible pids: 21` (the session's processes too; x saw 20).
- As uid 1000 in P: `wc -c < /var/lib/oc-slot/.config/sunshine/credentials/cakey.pem` → `1704`, i.e. **the Sunshine private key is readable** (owner = the player uid).

## Comparison

| | a: child mount ns + pid ns (from R) | b: `open_tree`/`fsmount` + `move_mount` into P |
| --- | --- | --- |
| Pads | `/dev` slave of R's shared `/dev`: broker binds and unbinds propagate (hot-plug seen) | P already a slave of R: same |
| X11 / PipeWire | Sockets bound into the private `/tmp`; abstract X11 socket via the shared netns | Shared `/tmp` |
| Slot state (`/var/lib/oc-slot`: Sunshine key, pairing, web UI creds) | Detached | **Visible and readable** (same uid) |
| Previous profile's `/tmp`, `/dev/shm` | Private tmpfs per profile, gone with the namespace | **Visible** (`left-by-x`) |
| Session processes | Not visible (own `/proc`, 4 pids) | Visible in `/proc` (20–21 pids): environ, cmdline, `/proc/<pid>/root` of same-uid session processes |
| `/proc` masks | Re-created (masks moved onto the new proc): `kcore` → null, `sys` ro | Unchanged (P's proc) |
| Unmount on switch | Implicit: namespace freed with its last process. Nothing to unmount, and no `EBUSY` possible | Explicit `umount` in P. Fails with `EBUSY` if anything still uses the view; needs the pinned P namespace |
| Root work per pick | `unshare` + 8 mount ops in a shell; no new code | A custom helper for the new mount API (Python `ctypes`; Rust in `ocd` would use `rustix`/`nix`); `setns` needs a single-threaded process |
| Effect on the session | None: the session's namespace never changes | Mounts appear in the namespace of Sunshine, labwc and PipeWire (harmless here, since their HOME is elsewhere) |
| Failure rollback | Exit of the setup shell (namespace dies) | Explicit unmounts in reverse order |

## Problems found and fixes

1. **Root of the slot cannot open the player's namespaces.** The container has no `CAP_SYS_PTRACE`, so root in R gets `Permission denied` on `/proc/<uid-1000 pid>/{ns/mnt,environ,root}`, and `nsenter -t <sunshine>` fails. Fix: while the session shell is still root, R bind-mounts its `ns/mnt` at `/run/oc-ctl/session.mnt` (pinned; `nsenter --mount=<file>` and `setns` work on it). Profile processes are found through `/proc/<pid>/status` `NSpid` (world-readable): only profile processes sit in a nested pid namespace.
2. **`unshare --mount-proc` drops podman's `/proc` masks.** The fresh proc is mounted over the masked one: `/proc/kcore`, `keys`, `timer_list`, `interrupts`, `sysrq-trigger` and the read-only `sys`, `bus`, `fs`, `irq` (and CDI's `/proc/driver/nvidia/params`) would be the raw files. Fix: mount the new proc at `/mnt`, `mount --move` every mask from the old `/proc` into it, then move it over `/proc`. The setup checks that the mask count matches. Observed in the profile: `/proc/kcore: character special file`, `/proc/sys: ro`.
3. **Shared `/tmp` and `/dev/shm` leak between profiles** (found with b, which keeps them). Fix in a: per-profile tmpfs for both, with the session's `/tmp/.X11-unix` and `/tmp/xdg-player` bound in.
4. **Race in the first b version.** `pick` read the pid-namespace init (the child of `unshare --fork`) before it existed, timed out, and killed only the parent. That left x's processes running untracked, and the next `pick` stacked y's mounts on x's in P. Fix: retry finding the init. On any failed start, kill every nested-pid-ns process and undo the b mounts. Before mounting, `pick` refuses (rc 5) if untracked profile processes or extra mounts in P exist (both observed above).
5. `oc-input-probe` as root of the slot cannot open `/dev/uhid`: the host node is `nicolas:input` and container root maps to a subuid. The test pad runs as uid 1000 in R (host-side test tool only).
6. Files that root creates through the bind mounts (overlay `lib-work/work`) belong to the host subuid. The host user cannot remove them without `podman unshare`.

## Risks and remaining gaps

- **Shared by design between session and profile:**
  - network namespace: the profile can reach the Sunshine web UI on `127.0.0.1:49190`, a deferred S10 item.
  - SysV IPC, needed by Xwayland MIT-SHM.
  - the Wayland socket.
  - uid 1000. A profile process with the same uid cannot see session processes in a (own pid namespace and `/proc`), but it shares the X11 server with the session (any X11 client can read other X11 windows' input and images, as on any X server).
- **`/dev/uhid` is visible to profile processes** (the container device, as in T3): the hostile-slot untagged/forged uhid gap (S10, accepted) is unchanged.
- **Steam not tested.** Stopping a profile is `SIGKILL` of the pid-namespace init. Real Steam needs a graceful `steam -shutdown` with a timeout first (to be designed in T5). Steam's own needs (`/dev/shm` size, pressure-vessel's nested user/mount namespaces inside the profile namespace, 32-bit libs) are T3's spike.
- Login mode (one-time Steam sign-in as a window on the desktop) still mounts a profile HOME directly at container start. It must be moved onto the same mechanism (T5/T3).
- `/run/oc-ctl` sits on the container rootfs (0700 root). It is listed, not readable, from profile views (`Permission denied`).
- One profile per slot is assumed (`profile_pids` treats every nested pid namespace as the profile).
- Scratch and state: `spikes/.state/profile-mount/` (about 5 MB, includes copies of slot p's Sunshine identity and the probe client's state, and the test profile `bad`). The `lib-work/work` dirs are subuid-owned, so remove them with `podman unshare rm -rf spikes/.state/profile-mount`. The image `localhost/open-console-profile:spike` is kept (a thin layer over `open-console-input`).

## Recommendation

Use **mechanism a** in `ocd` (ADR 0002): a per-profile child mount namespace plus pid namespace created by the slot's root from R, with `/dev` propagation for the broker's pads, a private `/tmp` and `/dev/shm`, re-created `/proc` masks, and a single "ready" handshake. `ocd` calls one in-container root command per pick or stop. Mechanism b stays as a fallback only if something must be mounted into the running session itself. Even then, profile processes should not run in P.
