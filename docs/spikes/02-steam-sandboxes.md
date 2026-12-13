# Spike 02: two Steam sandboxes over one read-only library

Date: 2026-12-12 · Task: `odd/tasks/phase-0-spikes.md` T2 (S1, S6) · Scripts: `spikes/02-steam-sandboxes/`

## Result (preparation stage)

Two rootless Podman slots, `oc-steam-a` and `oc-steam-b`, are running. Each one has its own HOME, its own Steam client (gamepad UI, at the sign-in screen), its own Sunshine with NVENC, and a private overlay over the real Steam library. The real library is only the read-only lower layer: writes from a slot land in that slot's `upper` dir, and the real files' mtime and size did not change.

Not proven yet (needs the human, see "Awaiting human"): two different accounts signed in, and LEGO Worlds and Valheim running at the same time. Pairing surviving a restart is set up (state lives in the bind-mounted HOME) but untested until a device is paired.

**Deviation from the plan: no gamescope.** Steam runs directly in the headless labwc session. Nested gamescope made the Steam UI reload in a loop (details under "Problems found and fixes"). `GAMESCOPE=1 ./run.sh up a` still selects the gamescope path.

## Setup

- Image `localhost/open-console-steam:spike`, `FROM localhost/open-console-slot:spike` (T1). It adds `[multilib]`, `steam`, `lib32-libglvnd`, `lib32-vulkan-icd-loader`, `lib32-pipewire`, `ttf-dejavu`, `xorg-xwayland`, `wtype` and `grim`. pacman runs with `--assume-installed vulkan-driver --assume-installed lib32-vulkan-driver`, so the image installs **no NVIDIA package** (pacman also pulled `lib32-mesa` as a GL dependency).
- 64-bit NVIDIA userspace comes through CDI (`--device nvidia.com/gpu=all`). Podman uses the auto-generated `/var/run/cdi/nvidia.yaml` (620.85.02). The stale `/etc/cdi/nvidia.yaml` still names 620.70.06.
- 32-bit NVIDIA userspace: **CDI does not inject any** (the spec has no `/usr/lib32` entries). `run.sh` bind-mounts every `/usr/lib32` file of the host's `lib32-nvidia-utils` (60 paths, from `pacman -Qlq`) read-only at the same path. The libraries therefore always match the host driver and the image never pins a version. The container starts as root inside the user namespace only to run `ldconfig`, then drops to uid 1000 with `setpriv` (`root-entrypoint.sh`).
- Per slot (`./run.sh up a|b`):
  - `--userns=keep-id --user 0` (drops to player), `--shm-size=1g`, `--ulimit host`.
  - `-v spikes/.state/steam-<x>/home:/home/player`: the Steam install, the Steam login and the Sunshine config, certificates and paired clients (`~/.config/sunshine/sunshine_state.json`, `credentials/`) all persist here.
  - `-v spikes/.state/steam-<x>/library:/library`: the library root of the sandbox.
  - `-v ~/.local/share/Steam/steamapps:/library/steamapps:O,upperdir=.../steam-<x>/upper,workdir=.../steam-<x>/work`: a kernel overlay (`userxattr`), with the real library as the read-only lower layer.
  - `--network=pasta` with only the Sunshine ports published (see "Network").
- In the slot: private D-Bus and PipeWire, headless labwc at 1920x1080, then `DISPLAY=:0 steam -gamepadui` on labwc's own Xwayland (restarted if it exits), then Sunshine (`capture = wlr`, `encoder = nvenc`). On first start the entrypoint seeds `~/.local/share/Steam/steamapps/libraryfolders.vdf` (and `config/`) with `/library` as library `"1"`. Steam picked it up: `ShareExistingSteamLibraries: sharing Steam libraries: /library` (both slots).
- Network: each slot has its own network namespace through pasta; ports are published explicitly.

  | Slot | Container | TCP | UDP | Web UI |
  | --- | --- | --- | --- | --- |
  | A | `oc-steam-a` | 48984, 48989, 48990, 49010 | 48998, 48999, 49000, 49002 | `https://127.0.0.1:48990` |
  | B | `oc-steam-b` | 49084, 49089, 49090, 49110 | 49098, 49099, 49100, 49102 | `https://127.0.0.1:49090` |

  Web UI credentials: `slot` / `slot` (set only when the HOME has no Sunshine state yet). Use `127.0.0.1`, not `localhost`: `localhost` resolves to `::1` and Sunshine listens on IPv4 only (curl got `000`).
- `run.sh` also has `shot a|b` (grim screenshot to `spikes/.state/steam-<x>/home/slot-shot.png`), `launch a|b <appid>` (`steam steam://rungameid/<appid>` inside the slot), and `type a|b <text>` / `key a|b <key>...` (wtype, the virtual keyboard in labwc).

## Evidence (observed)

| Check | Observed |
| --- | --- |
| Image build | `./run.sh build` exit 0. `pacman -Q` in the image: steam 1.0.0.87-3, gamescope 3.17.1-1 (no file caps), sunshine 2026.914.233613-1. No `nvidia-*` package. `ldd /usr/sbin/sunshine` and `ldd /usr/bin/gamescope`: 0 `not found` |
| 32-bit NVIDIA | In each slot, `ldconfig -p`: `libGLX_nvidia.so.0 (libc6) => /usr/lib32/libGLX_nvidia.so.0`, `libEGL_nvidia.so.0 (libc6)`, `libnvidia-glcore.so.620.85.02 (libc6)`. `ldd /usr/lib32/libGLX_nvidia.so.0`: 0 `not found`. Steam `steamsysinfo`/console reports `NVIDIA GeForce RTX 4060`, `driver_version 620.85.2` |
| Containers | `podman ps`: `oc-steam-a Up 3 minutes`, `oc-steam-b Up 3 minutes` |
| Capture | both: `[wayland] Name: HEADLESS-1`, `Found monitor: Headless output 1`, `Resolution: 1920x1080` |
| NVENC | both: `Found H.264 encoder: h264_nvenc [nvenc]`, `Found HEVC encoder: hevc_nvenc [nvenc]`, `Found AV1 encoder: av1_nvenc [nvenc]` |
| Ports (host `ss -tulpn`) | the TCP/UDP ports in the table above, held by `passt.avx2` (one pid per slot); inside slot A `ss -tuln`: 48984, 48989, 48990, 49010 |
| Reachability | `curl https://127.0.0.1:48990/` and `https://<host-lan-ip>:48990/` → 401; same for 49090. `http://<host-lan-ip>:48989/serverinfo` → `hostname oc-steam-a, HttpsPort 48984, PairStatus 0`; port 49089 → `oc-steam-b, HttpsPort 49084` |
| Steam running | `pgrep -a` in both: `steamrt64/steam -srt-logger-opened -gamepadui`, `./steamwebhelper -nocrashdialog ...`, pressure-vessel `pv-adverb` (the Steam runtime container works nested in rootless Podman) |
| Login UI | `steamui_login.txt`: `SetLoginState: WaitingForCredentials - OK`. `grim` screenshots of both slots show the Big Picture "Sign in" screen with QR code and account name/password fields |
| Library visible | in each slot: `ls /library/steamapps \| head` → `appmanifest_1070560.acf, appmanifest_108600.acf, ...`; `common/` contains `LEGO Worlds` and `Valheim` |
| Writes go to upper | in each slot as player: `echo slot-a > /library/steamapps/oc-write-test-a.txt` → ok; the file appears in `spikes/.state/steam-a/upper/` (b likewise); `ls ~/.local/share/Steam/steamapps/oc-write-test-*` on the host → `No such file or directory` |
| Real library unchanged | `stat -c '%Y %s %n'`, before and after (identical): `1797104210 846 appmanifest_332310.acf`, `1797087070 748 appmanifest_892970.acf`, `1797107043 645 libraryfolders.vdf` |
| Host X11 untouched | inside the slot `ss -xl`: `@/tmp/.X11-unix/X0` (abstract) is listening; on the host `ss -xl \| grep -c '@/tmp/.X11'` → 0 |
| No input path to the host | `/dev/uinput` is absent in the slots; `/dev` has only nvidia* and `dri/card1`, `dri/renderD128` |
| Disk | `/home` 25 GB free at the start, 20 GB at the end. Each slot HOME holds about 3 GB (Steam client + runtimes); both `upper` dirs are about 0 (test files only) |

## Problems found and fixes

1. **CDI has no 32-bit NVIDIA libraries.** Steam and Proton need them. Fix: bind-mount the host's `lib32-nvidia-utils` files read-only, then run `ldconfig` at container start (root inside the user namespace, then drop with `setpriv`). Rejected: installing `lib32-nvidia-utils` in the image. Arch does have 620.85.02 today, but that would pin the image to one driver and break after the next host driver update.
2. **pacman picks GPU driver providers.** Without hints, `steam`'s `vulkan-driver`/`lib32-vulkan-driver` dependencies pulled `nvidia-utils` into the image. Fix: `--assume-installed` for both virtual packages.
3. **Nested gamescope breaks the Steam UI.** We ran `gamescope --backend wayland -W 1920 -H 1080 -f [-e] -- steam -gamepadui` inside labwc. gamescope itself started (`Starting Xwayland on :1`, `Post-Initted Wayland backend`) and Steam signed in to the CM. However, `steamwebhelper` killed and recreated its UI tab about every 3 s: `cef_log.txt` showed `Tab Killed: https://steamloopback.host/` 336 times, and `steamui_login.txt` repeated `UI Request: connect`. The labwc output stayed black. These variants did not help: no `-e`, `-cef-disable-gpu -cef-disable-gpu-compositing`, and `-no-cef-sandbox`. Running Steam directly on labwc's Xwayland: zero new `Tab Killed` entries, and the sign-in screen rendered. Fix for the spike: `GAMESCOPE=0` is the default. Root cause unknown. Gamescope per game (e.g. a launch option) is still open.
4. **Steam without gamescope needs `DISPLAY`.** The first fallback run showed `Unable to open X11 display, exiting` (zenity dialog). Fix: `DISPLAY=:0`, labwc's Xwayland.
5. **Host networking would leak X11 (inferred from observation, not reproduced).** Xwayland inside the slot listens on the *abstract* socket `@/tmp/.X11-unix/X0`. Abstract sockets belong to the network namespace. The host's Hyprland Xwayland has only path sockets (`/tmp/.X11-unix/X0`), and libxcb tries the abstract name first. With T1's `--network=host`, a desktop X11 app using `DISPLAY=:0` could therefore open its window inside the slot. That breaks S6. Fix: per-slot network namespace (`--network=pasta`) with explicit published ports. Sunshine already had no mDNS in T1 (no avahi in the container), so Moonlight discovery is unchanged: add the host manually by IP and port. Two Steam clients plus the desktop's Steam also no longer share ports such as 27036.
6. **`/dev/shm` is 64 MB by default.** It is too small for steamwebhelper (Chromium), so it is set to `--shm-size=1g` up front (preventive, no failure observed).
7. **Sunshine credentials.** T1 reset them on every start. Now they are set only if `sunshine_state.json` is missing, so paired clients are never reset. The Sunshine certificate (`~/.config/sunshine/credentials/`) also persists now. In T1 it was regenerated on each `--rm` run, which invalidated pairings.

## Risks and open points

- **No input from Moonlight.** Sunshine injects input through `/dev/uinput`, which the slots do not have. Mapping it would also create input devices that the host desktop picks up (S6), so this stays T3 work. The stream is view-only, and the sign-in and game launch below are designed for that.
- **Disk growth in `upper`.** If a slot's Steam decides to update or verify a game, Proton or a runtime in `/library`, every changed file is copied up into `spikes/.state/steam-<x>/upper` (possibly GBs). Watch it with `du -sh spikes/.state/steam-*/upper`. The real library is never written. `/home` has 20 GB free.
- **Ownership.** A slot only shows a game as installed if its account owns it (the appmanifests in the lower layer carry the desktop account as `LastOwner`). Account 2 may not own LEGO Worlds or Valheim (L11).
- **Proton prefix.** LEGO Worlds' `compatdata/332310` comes from the desktop through the overlay. The first launch from a slot copies the prefix files it touches into `upper` (fine, but not shared back).
- Test files `oc-write-test-a.txt` / `-b.txt` stay in each `upper` and are visible inside the slots as `/library/steamapps/oc-write-test-*.txt`. They are harmless and are removed by deleting the state dirs.

## Awaiting human

Both slots are UP and at the Steam sign-in screen. Commands run from `spikes/02-steam-sandboxes/`.

1. **Pair a device to slot A.** In Moonlight on phone 1, add the host manually as `<host-lan-ip>:48989`. Moonlight shows a PIN. Enter it at `https://<host-lan-ip>:48990` (user `slot`, password `slot`), PIN page, or hand the PIN to the agent. Then stream the "Open Console" app. The previous T4 pairing was against T1's throwaway container and does not carry over.
2. **Pair a device to slot B.** On phone 2 or the Google TV, add `<host-lan-ip>:49089` and enter the PIN at `https://<host-lan-ip>:49090`.
3. **Sign in to account 1 in slot A.** The stream has no input (see Risks), so use the QR code: in the Steam mobile app of account 1, scan the QR shown in the slot A stream. Fallback if that account has no mobile app: `./run.sh type a '<account name>'`, `./run.sh key a Tab`, `./run.sh type a '<password>'`, `./run.sh key a Return` (best effort; check with `./run.sh shot a`). Steam Guard codes can be typed the same way.
4. **Sign in to account 2 in slot B** the same way (`b`).
5. **Check the library in each slot.** Big Picture → Library should list LEGO Worlds and Valheim as installed if the account owns them. If account 2 owns neither, pick another installed game it owns, or use Steam Family sharing.
6. **Start the games:** `./run.sh launch a 332310` (LEGO Worlds, Proton) and `./run.sh launch b 892970` (Valheim, native). Confirm in each Moonlight stream that the game renders, and that both run at the same time.
7. **Report back.** The agent then records the evidence (`./run.sh status`, `./run.sh shot a|b`, `du -sh spikes/.state/steam-*/upper`, the before/after `stat` of the real library), restarts one slot (`./run.sh down a && ./run.sh up a`) to show that pairing and the Steam login survive, and checks `spikes/.state/steam-*/upper` for what the games wrote.

Stop the slots with `./run.sh down a` / `./run.sh down b`.

## Result with the human (2026-12-12)

S1 met: two Steam sandboxes, two different accounts, two different games running at the same time on one RTX 4060. Both games ran in the login-mode containers (sandbox windows on the desktop), not in the headless slots, and the Moonlight stream was not checked (see "Two games at once").

### Sign-in: login mode on the desktop

The headless slots had no usable input (no uinput, T3) and `grim` screenshots of the Steam window came out black, so the QR could not be shown. Added `./run.sh login a|b`: the same sandbox (same HOME, same library overlay) with labwc using the wayland backend as a window on the host desktop (host Wayland socket mounted), no Sunshine. The user signed in with "Remember me"; after `./run.sh up a|b` the headless slot logged on alone:

| Slot | Account (SteamID) | Observed |
| --- | --- | --- |
| A | <steam-account-1> | `RecvMsgClientLogOnResponse() : processing complete`, `SetLoginState: Success - OK` |
| B | <steam-account-2> | `RecvMsgClientLogOnResponse() : processing complete` |

Product implication: account sign-in is a one-time, per-profile action of the desktop app, shown as a window on the PC; remote sessions then start already logged in.

Caveat: login mode mounts the raw host Wayland socket (Hyprland) into the container. Anything in the sandbox can then use what Hyprland offers any client: screencopy of the desktop, virtual keyboard and pointer, and the clipboard. A restricted socket (security-context-v1 or compositor permissions) is a phase-1 design item.

### Two games at once

**Both games ran in the login-mode containers**, as windows on the desktop (labwc on the host Wayland socket), **not in the headless slots**, and the Moonlight stream was not checked. Running two games in headless slots while streaming is not shown by this spike. Games were started from the login-mode windows (dialogs like "Play Valheim" and Proton setup need input that the headless slot lacks; `steam://rungameid` from outside started a session but stopped at a dialog).

| Check | Observed |
| --- | --- |
| Slot A process | `LEGO_Worlds_DX11.EXE` under `Proton - Experimental`, `SteamLaunch AppId=332310` |
| Slot B process | `/library/steamapps/common/Valheim/valheim.x86_64`, `SteamLaunch AppId=892970` |
| VRAM per game | LEGO Worlds 1129 MiB, Valheim 846 MiB |
| GPU total | 93 % utilization, 3736 / 8188 MiB, 62.9 °C (desktop included) |
| Host | load average 11.6 (12 CPUs), RAM 7 of 15 GB |
| Real library | stat of appmanifest_332310.acf, appmanifest_892970.acf, libraryfolders.vdf unchanged |

### Finding: each sandbox's Steam updates the shared library on its own

After about 15 minutes the overlay upper dirs held 18 GB: A 6.0 GB, B 12 GB.

| Upper content | A | B |
| --- | --- | --- |
| common/ (copied-up game and runtime files) | 3.7 GB | 7.2 GB |
| shadercache/ | 0.6 GB | 3.0 GB |
| compatdata/ (Proton prefixes) | 1.6 GB | 1.2 GB |

`common/` is not OverlayFS overhead: each sandbox's Steam ran updates by itself. B applied the Valheim update (Bundles files of 1763, 723, 545 MB); A updated SteamLinuxRuntime_4 and even Project Zomboid, which was never launched. Every write copies the whole file into that sandbox's upper layer, so each profile ends up with its own copy of updated games and the shared library stops being shared. Disk went from 20 GB to 12 GB free.

Consequences for the design (input for ADR and plan):

- Sandboxes must not update the library. Game and runtime updates happen once, in one place (a "library owner": the desktop's Steam or a dedicated updater sandbox), and sandboxes see the result.
- Inside sandboxes, automatic updates must be off (to verify: Steam per-app "only update when launched", download restrictions, or blocking writes to `common/`).
- What must stay per profile: compatdata (Proton prefixes with saves) and possibly shadercache; these are expected to grow per profile.
- A game whose library copy is outdated may refuse to launch until updated; the owner must keep the library current.
- The real library is the overlay's lower layer. OverlayFS does not support changing the lower layer while an overlay that uses it is mounted (the result is undefined). The library owner can therefore not update in place while slots run: options are to update only when no slot has the library mounted, or to use versioned snapshots of the library. Phase-1 design item.

### Other observations

- `grim` captures of the Xwayland Steam window are black; the Moonlight stream was not checked in this run.
- Stopping the B login container needed SIGKILL after 10 s; sign-in persisted anyway.
