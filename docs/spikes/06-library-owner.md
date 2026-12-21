# Spike 06 (phase 1): library owner and non-owner profiles over one Steam library

Date: 2026-12-13 (UTC) · Task: `odd/tasks/phase-1-remote-session.md` T3 (S5, S8) · Scripts: `spikes/06-library-owner/` · Builds on T1 (`docs/spikes/04-profile-mount.md`, `docs/adr/0002-profile-mount.md`) and the phase-0 finding "each sandbox's Steam updates the shared library on its own" (`docs/spikes/02-steam-sandboxes.md`)

## Result

With a fake library (no Steam, no game) the mechanism holds, on top of the T1 per-profile mount + pid namespace:

- **A non-owner profile launches an already-installed game without copying game files up.** In the T1 baseline the same launch copied the whole 1 MiB game file into the profile's upper; with `steamapps/common` mounted read-only in the non-owner profile every write to a game file fails `EROFS`, the profile's upper stays at 12–16 KB with **0 files under `common/`**, and the game file is still readable.
- **The owner profile updates.** Its writes land in the owner's own layer (`profiles/a/lib-upper`), the shared library (the overlay lower) stays byte-identical (mtime, size and sha256 of all 8 files, checked before and after every phase), and the next non-owner mount sees the new build.
- **The owner update is refused while another slot has the library mounted**: `pick` exits **6** and leaves the running slot untouched (phase-0 L27).
- **Steam tool dirs are the only writable exception inside `common/` (real-library throwaway test).** Pressure-vessel needs to lock `.ref` in its runtime and Proton locks `dist.lock`; those Steam tool directories (identified from tool appmanifests) are writable per-profile through the non-owner overlay, while every game directory stays under the read-only overlay. The throwaway test on the real library shows the previous `.ref` `EROFS` failure (RED), then the runtime runs with only a 0-byte `.ref` copied into the profile upper and the 620 MB mutable runtime copy relocated to the profile HOME (GREEN); `real-snapshot` is unchanged. Full Steam + game launch as B was run afterwards by the human (see "Human run (real Steam) — results").

The three options the task names were evaluated: **Steam configuration alone is not a guarantee** (the fake appmanifest already declared the app fully installed, and the copy-up happened anyway); **read-only `steamapps/common` in the overlay is the guarantee**; **both** is the recommendation (the read-only mount enforces, Steam's per-app update setting only reduces the attempts and the error surface). Real Steam as B and A is **not** run in the machine run here: the exact steps for Nicolas are below, with the expected output of every check, and the results of his run are in "Human run (real Steam) — results".

**Specs covered.** **S5** (only the owner profile updates the shared library; other profiles never update it): enforced by the mounts plus two refusals — a non-owner may not use owner mode (rc 7) and the owner may not update while anyone else holds the library (rc 6) — and observed in sections 2–5; the real-Steam confirmation is the human run. **S8** (the desktop is sacred, the real Steam library is only ever a read-only lower layer): the shared library was unchanged (mtime, size, sha256) after every phase, including the owner's update, and nothing in the run touched the desktop — headless slots, no Steam on the host, the library mounted read-only.

**Slot input stack (T3 follow-up, slot p and q).** Both slots now start with the T3/T1 per-slot input stack (`SUNSHINE_PRELOAD`, per-slot tag, broker, slot group, shared `/dev` propagation into the profile namespace), so Moonlight's on-screen gamepad reaches the profile's Steam. Tags and groups reuse the installed host udev rule entries `oc-probe-p`/`oc-probe-q` (host gids 102002/102003 via `/etc/subgid`, container gids 2003/2004; no new rule or group): slot p `oc-lib-owner-p` uses gid 2003, slot q `oc-lib-owner-q` uses 2004. Verified without Steam in a throwaway container (§Problems 7); the real-Steam gamepad re-run is human step 6.

## Setup

Image `localhost/open-console-library-owner:spike`, `FROM localhost/open-console-profile:spike` (T1), which is `open-console-input` (T3) over `open-console-steam` (T2). It replaces T1's `oc-profile`, the mechanism-a setup and the profile session stand-in, and adds the real-Steam session:

| File | Purpose |
| --- | --- |
| `Containerfile` | Thin layer over the T1 image; installs the five files below, keeps T1's `oc-slot-root`, `oc-slot-session`, broker, `oc-devtag.so`; generates `/etc/machine-id` at build (never copied from the host) and the `en_US.UTF-8` locale |
| `oc-profile` | In-container root tool: `pick <name> <open\|owner\|nonowner> <launch\|update\|steam>`, `stop`, `status`. T1's fail-closed logic (rc 2/3/4/5) plus the library modes, the owner-only rule (rc 7) and the exclusivity rule (rc 6) |
| `setup-a.sh` | T1's mechanism a (own `/proc` with podman's masks moved over it, own `/tmp` and `/dev/shm`, privileged views detached, ready handshake, drop to uid 1000) plus the library mount(s) of the chosen mode, per-tool writable overlays in non-owner mode, and two self-checks of the mode's promise |
| `tool-dirs.sh` | Lists the Steam tool directories under `common/` from `appmanifest_*.acf` (see Mechanism); used by `setup-a.sh` for the non-owner tool-dir overlays |
| `profile-game.sh` | The profile session stand-in (uid 1000, `NoNewPrivs 1`, `CapBnd 0`). Reads the installed game, then performs the writes a game or Steam would perform and records the exact errno of each in `$HOME/.oc-game/report.txt` (host: `spikes/.state/library-owner/profiles/<p>/home/.oc-game/report.txt`) |
| `profile-steam.sh` | The real-Steam session for the human steps (same view, `dbus-run-session -- steam -gamepadui` so the profile gets its own session bus, seeds `libraryfolders.vdf` with `/library` once); in non-owner mode exports `PRESSURE_VESSEL_VARIABLE_DIR` under the profile HOME |
| `run.sh` | `build`, `init`, `init-human`, `up p\|q`, `down`, `pick`, `stop`, `status`, `report <p>`, `upper <p>`, `lower p`, `udevdb p\|q`, `holders`, `reset <p>`, `real-snapshot` |
| `evidence.sh` | The whole run below; writes `spikes/.state/library-owner/evidence.txt` |

Two probe slots (`oc-lib-owner-p`, base port 49289; `oc-lib-owner-q`, 49389) share **one** profile store, **one** library and **one** holders dir, so "another slot has the library mounted" is observed for real, not simulated. Each slot is the T1 slot: `podman run --init --userns=keep-id --user 0 --security-opt no-new-privileges --cap-add SYS_ADMIN --device nvidia.com/gpu=all --device /dev/uhid --network=pasta --shm-size=1g`, with `/dev` (ro at `/run/oc-host-dev`), the profile store, the library (ro) and the holders dir bind-mounted, plus the T3/T1 per-slot input stack: `-e SUNSHINE_PRELOAD=/usr/local/lib/oc-devtag.so -e OC_SLOT_TAG=<oc-probe-p|oc-probe-q> -e OC_DEVTAG_DEBUG=1 -e OC_BROKER=1 -e OC_SLOT_GID=<2003|2004>`. `OC_SLOT_TAG` reuses the installed udev rule's `oc-probe-p`/`oc-probe-q` entries (slot p container gid 2003 → host group `oc-probe-p` 102002, slot q 2004 → `oc-probe-q` 102003; `getent group oc-probe-p oc-probe-q`), so no host rule or group change is needed. Sunshine, labwc, Xwayland and PipeWire run as in T1; no client is needed for the fake-library run. The in-container broker binds only the tagged nodes into the shared `/dev` (propagated to the session and to the profile namespace), and the profile processes carry the slot group (`/run/oc-ctl/groups` written from `OC_SLOT_GID`).

Fake library (the overlay lower layer, deterministic so the sha256 values below are reproducible), mounted read-only at `/run/oc-library`:

```text
library/
  libraryfolders.vdf               53 B    0f641383…7d
  appmanifest_100.acf             113 B    12f84140…54   FakeGame, StateFlags 4, buildid 1
  appmanifest_200.acf              85 B    e50fb0f2…27   OtherGame
  common/FakeGame/game.bin    1048576 B    f381854e…1b   "FAKE-GAME-BUILD-1" repeated
  common/FakeGame/obsolete.txt     36 B    eedbaeea…8f
  common/OtherGame/other.bin     4096 B    31da6064…e0
  compatdata/100/pfx/…/save.dat    22 B    ec6316fe…32
  shadercache/100/pipe_cache.db    23 B    aaf49c26…75
```

Profiles `a` (library owner), `b` and `c` (non-owner), each `home/`, `lib-upper/`, `lib-work/`. Commands, from `spikes/06-library-owner/`: `./run.sh build && ./evidence.sh` (that starts and stops both slots).

## Mechanism

```text
R   container mount ns (catatonit PID 1: podman exec lands here; oc-profile runs here)
│   /run/oc-library            shared library, read-only bind        = overlay lower
│   /run/oc-profiles/<p>/      home/, lib-upper/, lib-work/          = per profile
│   /run/oc-library-holders/   one file per (slot, profile) holding the library
│   /dev                       shared; pads would propagate (T1, unused here)
└── profile mount ns + pid ns   [uid 1000, CapBnd 0, NoNewPrivs 1]   (T1 mechanism a)
        /home/player               bind of profiles/<p>/home
        /library/steamapps         overlay, shape depends on the mode:
                                     open      lowerdir=/run/oc-library
                                     owner     lowerdir=/run/oc-library
                                     nonowner  lowerdir=<owner>/lib-upper:/run/oc-library
        /library/steamapps/common  only in nonowner mode, a second overlay:
                                     lowerdir=<owner>/lib-upper/common:/run/oc-library/common
                                     (no upperdir -> mounted read-only -> EROFS on write)
        /library/steamapps/common/<tool>  one per Steam tool dir (tool-dirs.sh):
                                     lowerdir=<owner>/lib-upper/common/<tool>:/run/oc-library/common/<tool>
                                     upperdir=<profile>/lib-upper/common/<tool>,
                                     workdir=<profile>/lib-tool-work/<tool>
                                     (writable; only tool lock/runtime files copy up)
```

- **The owner's upper is the committed layer.** A's updates land in `profiles/a/lib-upper`, never in the real library, so S8 holds even while the owner updates. Every non-owner mount adds it as the **first** lower, so a non-owner sees the owner's builds over the immutable base.
- **Game files are read-only for non-owners by mount, not by permission.** All profiles share uid 1000, so permissions cannot separate them (T1 finding). The read-only overlay on `common/` makes every write — modify, create, delete, mkdir — fail with `EROFS` for anything the profile runs, at any uid.
- **Tool dirs are the smallest writable exception, identified from tool appmanifests (`tool-dirs.sh`).** Pressure-vessel opens/locks `.ref` in the Steam Linux Runtime base (`steamrt4_platform_*/files/.ref`) and writes its mutable runtime under `var/`; Proton locks `dist.lock` (`Proton 11.0/proton:570`). Making those tool dirs writable overlays keeps every game directory read-only. The rule reads every `appmanifest_*.acf` (shared library, then the owner's upper) and takes its `installdir` when the manifest `name` is `Steam Linux Runtime ...`, `Proton ...`, or appid 228980 `Steamworks Common Redistributables`; for Proton/Runtime the directory must also contain `toolmanifest.vdf` so a game named like `Proton ...` is not included. No directory-name glob is used. Limits: a future tool with a different manifest name/marker would not get the writable exception (Steam runtime/Proton fails with `EROFS`), and a game that both matches a tool name and ships `toolmanifest.vdf` would be wrongly included. On the real library it selects 9 dirs: `Proton - Experimental`, `Proton 10.0`, `Proton 11.0`, `Proton 9.0 (Beta)`, `SteamLinuxRuntime`, `SteamLinuxRuntime_4`, `SteamLinuxRuntime_sniper`, `SteamLinuxRuntime_soldier`, `Steamworks Shared`.
- **Pressure-vessel's mutable runtime copy goes to the profile HOME.** `PRESSURE_VESSEL_VARIABLE_DIR` (set by `profile-steam.sh` only in nonowner mode; the product runner must set it too when launching a game directly) points to `$HOME/.local/share/open-console/pressure-vessel`. Without it, default `var/` inside the writable tool dir would copy ~620 MB of temporary runtime per launch into `lib-upper/common/<tool>`; with it, only `.ref`/`dist.lock` 0-byte lock files copy up into `lib-upper/common/tool` and the ~620 MB copy lands in the profile HOME (not the library, not the upper).
- **Only `common/` is frozen (except tool dirs).** `compatdata/`, `shadercache/`, `downloading/`, `appmanifest_*.acf` and `libraryfolders.vdf` stay writable in the non-owner profile, because Steam writes them on every launch; they copy up into the profile's own upper (small files; see the disk note under risks).
- **Self-checks before the drop** (`setup-a.sh`): in `nonowner` mode the profile refuses to start unless `/library/steamapps/common` is its own overlay, mounted `ro`, and a write attempt fails; in `open`/`owner` mode it refuses unless `common` is writable. A mode whose promise does not hold starts no process.

## Evidence (observed)

Full log: `spikes/.state/library-owner/evidence.txt` (run `./evidence.sh`). Session PIDs (`sunshine=61 labwc=99 Xwayland=118 pipewire=83 wireplumber=88`) were identical in the first and the last check of the run: picking profiles and switching library modes never restarted the session (T1's property, unchanged).

### 1. RED — T1 baseline (`open`): a game launch copies the game files up

| Check | Observed |
| --- | --- |
| `./run.sh pick p b open launch` | rc 0, `profile b running (mode open, action launch): init pid 205 (NSpid: 205 1)` |
| Writes performed as uid 1000 | `common/FakeGame/game.bin modify -> OK`, `console.log create -> OK`, `savedgames-<mode>/ mkdir -> OK`, `obsolete.txt delete -> OK`, `compatdata … -> OK`, `shadercache … -> OK`, `appmanifest buildid 1->2 -> OK` |
| The game file after the launch | `sha256=dca430f9…75` (the profile's private, modified copy), the shared one is `f381854e…1b` |
| `./run.sh upper b` | `1.1M (5 files)`, including `1048576 ./common/FakeGame/game.bin`, `20 ./common/FakeGame/console.log`, `384 ./shadercache/100/pipe_cache.db` |
| Shared library | `lower layer unchanged (mtime, size, sha256)` |

This is the phase-0 finding reproduced (18 GB of copied-up games then) and the RED state this task removes.

### 2. GREEN — non-owner mode: the launch copies nothing, the writes are refused

| Check | Observed |
| --- | --- |
| `./run.sh pick p b nonowner launch` | rc 0; profile view mounts: `/library/steamapps oc-lib-b overlay rw,…lowerdir=/run/oc-profiles/a/lib-upper:/run/oc-library,upperdir=/run/oc-profiles/b/lib-upper…` and `/library/steamapps/common oc-lib-common-ro overlay ro,…lowerdir=/run/oc-profiles/a/lib-upper/common:/run/oc-library/common` |
| The game is there and readable | `game.bin: size=1048576 sha256=f381854e…1b` (same build as the shared library) |
| Writes as uid 1000 | `game.bin modify -> EROFS (Read-only file system)`, `console.log create -> EROFS`, `savedgames-<mode>/ mkdir -> EROFS`, `obsolete.txt delete -> EROFS` |
| Writes Steam needs on launch | `compatdata/100/pfx/…/save.dat create -> OK`, `shadercache/100/pipe_cache.db create -> OK`, `appmanifest_100.acf buildid 1->2 -> OK` |
| `./run.sh upper b` | `12K (3 files)`; **`files under b's upper common/: 0`** (an empty `common/` directory appears, no file content) |
| Shared library | `lower layer unchanged (mtime, size, sha256)` |

### 3. The owner updates; the non-owner sees the new build

| Check | Observed |
| --- | --- |
| `./run.sh pick p a owner update` | rc 0; `downloading/100/chunk create -> OK`, `appmanifest_100.acf buildid 1->2 -> OK`, `APPLY UPDATE: common/FakeGame/game.bin <- build 2 -> OK`, `sha256=e23e390a…9f` |
| `./run.sh upper a` | `1.1M (3 files)`: `113 ./appmanifest_100.acf`, `1048576 ./common/FakeGame/game.bin`, `1088 ./downloading/100/chunk` — the update went to the **owner's layer** |
| Shared library after the update | `lower layer unchanged (mtime, size, sha256)` (all 8 files, same mtime/size/sha256) |
| `./run.sh reset b && ./run.sh pick p b nonowner launch` | `game.bin: size=1048576 sha256=e23e390a…9f`, i.e. the non-owner reads the owner's build through the extra lower |
| Writes in that run | the four `common/` writes `EROFS` again; `files under b's upper common/: 0` |

### 4. A non-owner profile cannot apply an update even if its Steam tries

| Check | Observed |
| --- | --- |
| `./run.sh pick p b nonowner update` | `downloading/100/chunk create -> OK`, `appmanifest_100.acf buildid 1->2 -> OK`, `APPLY UPDATE: common/FakeGame/game.bin <- build 2 -> EROFS (Read-only file system)` |
| `./run.sh upper b` | `8.0K (2 files)`: `appmanifest_100.acf`, `downloading/100/chunk` — the download landed, the game files did not |
| Shared library | unchanged |

### 5. Owner update refused while another slot has the library mounted (L27)

| Check | Observed |
| --- | --- |
| `./run.sh pick p b nonowner launch`, `./run.sh pick q c nonowner launch` | both rc 0; `./run.sh holders` → `oc-lib-owner-p.b: nonowner launch`, `oc-lib-owner-q.c: nonowner launch` |
| `./run.sh pick p a owner update` (from slot p) | **rc 6**, `[oc-profile] library is mounted by: oc-lib-owner-q.c ; the owner updates only while no other slot or profile has it mounted (L27)` |
| What the refusal did to slot p | nothing: `active: b mode=nonowner … init=1280` still listed, session PIDs unchanged; slot q untouched |
| `./run.sh stop q` then `./run.sh pick p a owner update` | rc 0 (alone now) |

The check runs **before** the active profile is stopped, so a refused owner start never disturbs a running session.

### 6. Fail closed

| Case | Observed |
| --- | --- |
| Bad mode | `./run.sh pick p b bogusmode launch` → `mode must be open, owner or nonowner`, rc **2** |
| Profile not in the store | `./run.sh pick p nosuch nonowner launch` → `profile 'nosuch' has no home/, lib-upper/ or lib-work/ in the profile store`, rc **3** |
| Non-owner profile in owner mode | `./run.sh pick p b owner launch` → `profile 'b' is not the library owner (owner: 'a'); only it updates the library`, rc **7** |
| Library overlay rejected by the kernel (`lib-work -> lib-upper/work`) | `mount: /library/steamapps: wrong fs type, bad option, bad superblock on oc-lib-bad-overlay…`, `[profile-a] library overlay (owner layer : shared library) failed`, rc **4**, no profile process |
| Injected failure at `home`, `library`, `detach` (`OC_FAULT=<step>`) | each `[profile-a] injected failure at step '<step>'` + `setup failed (rc 1); no profile process started`, rc **4**, `active: none` |
| After all of them | session PIDs unchanged, `library holders:` empty, no overlay left in R |

### 7. Real Steam runtime in a non-owner overlay (throwaway container, real library)

Run in a throwaway container from the rebuilt image with the real library bind-mounted **read-only** (`-v ~/.local/share/Steam/steamapps:/run/oc-library:ro`), matching mounts in a scratch tmpfs inside the container, as uid 1000 with `--security-opt no-new-privileges` and an empty bounding set (`setpriv --reuid=1000 --regid=1000 --clear-groups --inh-caps=-all --bounding-set=-all --no-new-privs`). No Steam client was run; slot p/q were untouched. The library `real-snapshot` before and after was identical (`common bytes: 20674236322`, `game dirs: 16`, `fingerprint: f87575d6f16e2e91bb14bd3231a4562b45cb0e33827b4e8f2de91d7ae5ed30e7`).

| Check | Observed |
| --- | --- |
| **RED** — old mount shape (`common/` read-only overlay only, no tool overlay): `'/library/steamapps/common/SteamLinuxRuntime_4'/_v2-entry-point --verb=run -- true` | rc **1**, `pressure-vessel-wrap[9]: E: openat(/library/steamapps/common/SteamLinuxRuntime_4/steamrt4_platform_4.0.20261110.268882/files/.ref): Read-only file system`; upper files `0`, bytes `0` |
| Tool dirs selected by `tool-dirs.sh` on the real library | 9 lines: `Proton - Experimental`, `Proton 10.0`, `Proton 11.0`, `Proton 9.0 (Beta)`, `SteamLinuxRuntime`, `SteamLinuxRuntime_4`, `SteamLinuxRuntime_sniper`, `SteamLinuxRuntime_soldier`, `Steamworks Shared` |
| **GREEN** — read-only `common/` plus one writable overlay per tool dir, `PRESSURE_VESSEL_VARIABLE_DIR` in scratch HOME: `'/library/steamapps/common/SteamLinuxRuntime_4'/_v2-entry-point --verb=run -- sh -c 'echo ok-inside'` | rc **0**, stdout `ok-inside`, **0** `pressure-vessel: E:` lines (harmless W hardlink-fallback warnings because the variable dir is on a different mount); all 9 tool overlays mounted |
| Upper after GREEN (`find <upper>/common -type f`) | **1 file**: `0 bytes common/SteamLinuxRuntime_4/steamrt4_platform_4.0.20261110.268882/files/.ref` (0 file bytes; `du -sb` 0 on tmpfs); **no game files/dirs** |
| Mutable runtime copy in HOME after GREEN | `620M` (`$HOME/.local/share/open-console/pressure-vessel/tmp-*/usr`), outside `lib-upper`; pressure-vessel falling back to copying because hard-link cross-device from the overlay lower |
| Proton lock path as uid 1000 | `FileLock("dist.lock")` in `/library/steamapps/common/Proton 11.0` acquired/released OK; upper gained only `0 bytes common/Proton 11.0/dist.lock` (0 bytes); actual Proton game launch not run (needs Steam/prefix) |
| Game dir still read-only | uid 1000 write `: > '/library/steamapps/common/LEGO Worlds/.oc-write'` refused (`EROFS`, probe in subshell); only tool dirs are writable; 9 tool overlays present |

## Options evaluated (S5)

| Option | What the spike shows | Verdict |
| --- | --- | --- |
| **Steam configuration** (per-app `AutoUpdateBehavior` "only update when launched" in `userdata/<id>/config/localconfig.vdf`, no library-wide read-only switch in the client) | The fake appmanifest already declared the app fully installed (`StateFlags 4`, `buildid 1`) — the closest filesystem-visible analogue of "do not update" — and the T1 baseline still copied the game up on the first write. Configuration is a promise of the client, not a filesystem guarantee; and a non-owner Steam has no setting that makes a library folder unwritable | Necessary as politeness (fewer update attempts, less `downloading/` churn), **not sufficient** |
| **Read-only `steamapps/common` in the overlay** | `EROFS` on modify/create/mkdir/delete of game files, `0` files copied into the non-owner upper, game still readable, shared library untouched; enforced by the kernel regardless of uid or client behaviour; installed only for the non-owner view, so the owner's overlay is unchanged | **The guarantee**; recommended |
| **Both** | As above: read-only `common` enforces, Steam config avoids the useless attempts that would otherwise surface as Steam errors | **Recommended** |

## Owner update flow (what the product needs, L27)

1. **Who may update:** only the library owner profile (S5: the first profile, A). `pick` refuses owner mode for any other profile (rc 7).
2. **Exclusivity:** the owner may only start in owner mode while no other slot or profile has the library mounted (L27). Each slot records a holder file per (slot, profile) in a **host-shared** dir, so the rule works across slots; the owner start refuses with rc 6 and names the holder. Observed with two real slots.
3. **Where the update goes:** the owner's own upper (`profiles/a/lib-upper`), which is the committed layer every non-owner mount takes as its first lower. The real Steam library stays the immutable base — so the "read-only OverlayFS lower layer" rule of S8 holds during updates too, and the owner never needs a writable mount of `~/.local/share/Steam/steamapps`.
4. **Ordering:** the committed layer must be quiescent while it is someone's lower (OverlayFS does not support changing a lower of a mounted overlay), so: owner mounts and writes → owner stops (its namespace is freed with its mounts, T1) → non-owner mounts may start. The product sequence is `ocd` takes the library reservation → owner starts → owner stops → reservation released.
5. **Holder expiry:** a stopped or crashed slot leaves its holder behind (`podman stop` did, observed). `ocd` must expire holders of slots it knows are not running, otherwise the owner can never update; the spike does that for its own slot in `up` and `init`.
6. **Interaction with S7:** one profile per session stays `ocd`'s rule; the library reservation is a second, independent lock keyed on the library, not on the profile.
7. **What is still open (design, not spike):** who owns the library *against the desktop's Steam*. L27 says the first profile; but the desktop Steam also writes `~/.local/share/Steam/steamapps`, and a lower that changes while a slot has it mounted is undefined. Options: the desktop stops using that library; Open Console keeps its committed layer on top and the desktop never updates during sessions; or versioned library snapshots (phase-0 option). The mechanism built here works with all three.

## Steam-specific risks (to confirm with the real-Steam run)

- **pressure-vessel / Steam runtime:** Steam's runtime container creates its own user and mount namespaces inside the profile namespace (it worked in rootless Podman in phase 0). With `common/` read-only the runtime needed to open/lock `.ref` and Proton needed `dist.lock`, which failed `EROFS` (fixed by the tool-dir exception, §Problems 8; verified offline in §Evidence 7, full Steam launch is the human run). Its mutable runtime copy is redirected to the profile HOME via `PRESSURE_VESSEL_VARIABLE_DIR` (~620 MB per launch, GC'd next launch); the product runner must set that variable when launching a game directly, not only in the spike's Steam session.
- **`appmanifest_*.acf` and `steamapps/` metadata:** Steam rewrites appmanifests (StateFlags, `BytesToDownload`, `LastUpdated`) and its own `libraryfolders.vdf` copy on launch. In a non-owner profile those writes copy the small files into that profile's upper and may leave Steam believing the app is not fully installed. Verify in the real run; the read-only `common/` mount must not be extended to the appmanifests, or Steam stops listing the game.
- **`downloading/` then apply:** a non-owner Steam can download a whole update into its writable `downloading/` and only fail when moving files into `common/` (observed in the fake library: chunk OK, apply `EROFS`). That is wasted bandwidth and disk, and Steam may surface an error. Per-app "only update when launched" narrows it; the mount is what prevents the library from changing.
- **`shadercache/` and `compatdata/`:** writable, so the first write copies the shared file into the profile's upper (phase 0 measured 0.6 GB shadercache and 1.6 GB compatdata per slot). If that is too much, the next step is to mount per-profile empty dirs over both instead of copying the shared ones; not built.
- **Games that write next to their binary** (portable configs, logs, launchers, some Windows games under Proton reaching the install dir through `Z:`) get `EROFS`. A per-game read-write overlay on `common/<Game>/` would cover it; not built.
- **Steam UI actions that need a writable install:** "Verify integrity", "Move install folder", "Uninstall" and applying a queued update will fail in a non-owner profile. They should be hidden or explained in the launcher (T6).
- **Licenses are separate from library ownership:** Steam only lists and launches apps the signed-in account owns (or that are family-shared). If B does not own the game it appears as not installed even though the files are there; this is why the launch check needs a game B owns.
- **The desktop's Steam as a second writer of the lower** (see the open item above).
- **Disk:** a non-owner upper now grows only with `compatdata`, `shadercache`, `downloading/` and appmanifests; the phase-0 18 GB case is removed by the read-only `common` (observed: 12–16 KB for a launch, 8 KB for a refused update, instead of 1.1 MB+ per game file).

## Human steps (needs Nicolas at the PC; no result from these is claimed here)

Everything runs from `spikes/06-library-owner/`. **Preconditions:** the phase-0 signed-in homes still exist (`spikes/.state/steam-a/home`, `steam-b/home`, ~6 GB together) and the real library is `~/.local/share/Steam/steamapps` (~20 GB, only ever mounted read-only). Only slot p is used; slot q must be down. A slot started before this input-stack/tool-dir change keeps the old container until `./run.sh stop p && ./run.sh down p && LIBRARY=real ./run.sh up p`.

1. **Space and build.**
   `df -h /home` → at least ~10 GB free (two 3 GB home copies).
   `./run.sh build` → `Successfully tagged localhost/open-console-library-owner:spike`.

2. **Fingerprint the real library before anything (read-only, ~1 min for 20 GB).**
   `./run.sh real-snapshot` → three lines, e.g.
   `common bytes: 20324079511` / `game dirs: 15` / `fingerprint: 0b9fa010…b2b8`.
   Save it. (If the desktop's Steam is open it may update appmanifests by itself; note that before comparing.)

3. **Give the two profiles the signed-in Steam homes** (copies; phase-0 state is never written).
   `./run.sh init && ./run.sh init-human` → `profiles/a/home <- …/.state/steam-a/home (3.2G)` and `profiles/b/home <- …/.state/steam-b/home (3.0G)`.

4. **Start the slot with the real library.**
   `LIBRARY=real ./run.sh up p` → a container id; after ~10 s `./run.sh status p` → `sunshine`, `labwc`, `Xwayland`, `pipewire`, `wireplumber` PIDs, `active: none`, `library holders:` empty.
   `podman exec -u 0 oc-lib-owner-p findmnt -n -o TARGET,SOURCE,FSTYPE,OPTIONS /run/oc-library` → the real path, mounted **`ro`**:
   `/run/oc-library /dev/…[/@home/…/.local/share/Steam/steamapps] btrfs ro,…`.
   (`./run.sh lower p` also prints every file with its sha256, which is only practical on the fake library.)
   Input stack up: `podman exec -u 0 oc-lib-owner-p cat /run/oc-ctl/groups` → ends `,2003`; `podman exec -u 0 oc-lib-owner-p pgrep -a -f oc-input-broker` → alive (without `OC_SLOT_TAG` it exits at once); `podman exec -u 0 oc-lib-owner-p pgrep -a sunshine` exists. On the host, once the phone connects and Sunshine creates its pad: `grep -A5 'Name="Sunshine' /proc/bus/input/devices` → `Phys=libvirtualhid/uhid/045e:0b20/…@oc-probe-p`, and `stat -c '%U:%G %a %n' /dev/input/<eventN>` → `root:oc-probe-p 660`.

5. **Pick B (non-owner) and start its Steam.**
   `./run.sh pick p b nonowner steam` → `[oc-profile] profile b running (mode nonowner, action steam): init pid <n>`; `./run.sh status p` → `library holders: oc-lib-owner-p.b`.
   `./run.sh report b` will not exist for Steam; read the profile log instead:
   `podman exec -u 0 oc-lib-owner-p cat /run/oc-ctl/profile.log` → `profile-steam: starting steam -gamepadui (nonowner library, DISPLAY=:0)` and, first time only, `seeded libraryfolders.vdf with /library`.

6. **Watch it.** Pair Moonlight (add host manually as `<host-lan-ip>:49289`; PIN at `https://127.0.0.1:49290`, credentials `slot`/`slot`) and stream the desktop app. Expected: labwc's output with Steam's Big Picture window, already signed in as the phase-0 B account.
   Input check: `podman exec -u 0 oc-lib-owner-p ls -l /dev/input` → the broker-bound `eventN`; on the host `grep -E '^(Uid|Gid|Groups):' /proc/<profile pid>/status` → host groups include `102002` (`oc-probe-p`; container view `2003`), and the profile's `/dev/input` holds only its own node (no host devices). In the stream the Moonlight on-screen gamepad should navigate Steam Big Picture; `grep -iE 'controller|X-Box' spikes/.state/library-owner/profiles/b/home/.local/share/Steam/logs/controller.txt | tail` should show controller/device lines.
   A udev database entry is **not required** for Steam's own controller detection (spike 03's real-Steam test detected a hot-plugged broker pad without udevd); `setup-a.sh` writes `/run/udev/data/c<maj:min>` for nodes present at profile start anyway, and `./run.sh udevdb p` re-writes them if the pad appears later (the spike-05 libmanette/Gamepad API workaround). If Steam still never reacts after the node opens, run `./run.sh udevdb p` and restart the profile.

7. **Launch the installed game as B.** Example: **LEGO Worlds** (appid 332310, installed, Proton). In the stream: Library → LEGO Worlds → Play. If B does not own it, `ls -1 ~/.local/share/Steam/steamapps/common` gives the installed list; any game B owns works.

8. **Checks after B ran (all of them matter):**
   - `find spikes/.state/library-owner/profiles/b/lib-upper/common -type f | wc -l` → only 0-byte tool-dir lock files (`.../SteamLinuxRuntime_4/.../files/.ref`, `.../Proton 11.0/dist.lock`, etc.), **no `common/<Game>` files or game data**; check with `find spikes/.state/library-owner/profiles/b/lib-upper/common -type f ! -path '*/SteamLinuxRuntime*' ! -path '*/Proton*' ! -path '*/Steamworks Shared/*' | wc -l` → `0`.
   - `find spikes/.state/library-owner/profiles/b/lib-upper -maxdepth 2 | head` → only `./`, `./common`, `./common/<tool dir>` (tool dirs from `./tool-dirs.sh ~/.local/share/Steam/steamapps`), `./appmanifest_*.acf`, `./compatdata`, `./shadercache`, maybe `./downloading` — **no `./common/<Game>`**.
   - `./run.sh upper b | head -1` → `upper b: <size> (<n> files)`; expected well under 1–2 GB (it grows only by the Proton prefix, shader cache and game downloads; tool lock files are 0 bytes and the ~620 MB mutable runtime copy is under profile HOME `.local/share/open-console/pressure-vessel`, not the upper), versus 5–10 GB if game files had been copied.
   - `./run.sh real-snapshot` → identical to step 2 (same `common bytes`, same `fingerprint`).
   - Steam log, for the record: `grep -iE 'error|fail|read-only' spikes/.state/library-owner/profiles/b/home/.local/share/Steam/logs/content_log.txt | tail` → expected: at most update/verify complaints about a read-only file system. Nothing there means Steam never tried to write `common/`.

9. **Switch to A (owner) and update.**
   `./run.sh stop p` → `profile b stopped`; `./run.sh pick p a owner steam` → rc 0 (the exclusivity check passes: no other holder).
   In the stream: Library → pick a game with a pending update (or "Verify integrity of game files" as a stand-in for an update) → let it run.

10. **Checks after A's update:**
    - `./run.sh upper a | head -1` → the owner's layer is now large; `find spikes/.state/library-owner/profiles/a/lib-upper/common -maxdepth 1` → `./common/<Game>` entries, i.e. the update landed in the owner's layer.
    - `./run.sh real-snapshot` → identical to step 2: the real library was **not** written, even by the owner (S8).
    - `grep '"buildid"' spikes/.state/library-owner/profiles/a/lib-upper/appmanifest_<appid>.acf` versus `grep '"buildid"' ~/.local/share/Steam/steamapps/appmanifest_<appid>.acf` → the owner's build is the newer one.
    - `./run.sh stop p`, `./run.sh pick p b nonowner steam` (or the fake check `./run.sh pick p b nonowner launch`): B now reports the owner's newer build; `find spikes/.state/library-owner/profiles/b/lib-upper/common -type f ! -path '*/SteamLinuxRuntime*' ! -path '*/Proton*' ! -path '*/Steamworks Shared/*' | wc -l` is still `0`.

11. **Cleanup:** `./run.sh stop p`, `./run.sh down p`; the state (including both copied homes and `evidence.txt`) stays in `spikes/.state/library-owner/` and is gitignored.

If any of the expected values does not appear, stop and report: the interesting failures are (a) Steam refusing to launch (pressure-vessel error other than the expected tool-dir `.ref`/`dist.lock` files), (b) game files or game data under `profiles/b/lib-upper/common` (0-byte tool-dir lock files are expected), (c) `real-snapshot` changing.

## Human run (real Steam) — results

Nicolas ran the human steps on slot `oc-lib-owner-p` (`p`) with the real library mounted read-only and a second phone streaming via Moonlight (2026-12-13 UTC). Three fixes were needed during the run, all in commit `30f280a` and documented in §Problems 6–8: per-profile D-Bus + `/etc/machine-id`, the slot gamepad stack (devtag/broker/slot gid), and writable overlays for Steam tool dirs plus `PRESSURE_VESSEL_VARIABLE_DIR`.

**Profile b (non-owner) — launch works, library untouched.**

| Check | Observed |
| --- | --- |
| Steam Big Picture as b | Listed **12 apps** from `/library`. |
| Game launch | LEGO Worlds (appid 332310, Proton 11 + Steam Linux Runtime 4) launched and played normally. |
| Moonlight on-screen gamepad | Worked in Steam Big Picture and inside the game (user confirmed: "Si funciona con el mando de pantalla", "si abrio el juego y estoy jugando dentro lo mas normal.", "Si funcionaba bien el control"). |
| Non-tool files under b's `lib-upper/common` after playing | **0** |
| Tool files under b's `lib-upper/common` | Only `common/Proton 11.0/dist.lock` and `common/SteamLinuxRuntime_4/steamrt4_platform_4.0.20261110.268882/files/.ref` |
| `./run.sh upper b` | `302M (462 files)` — the Proton prefix and shader cache, no game data (`40K`, 0 common files once b stopped) |
| `real-snapshot` before the run, while playing and after b stopped | identical: `common bytes: 20674236322`, `game dirs: 16`, `fingerprint: f87575d6f16e2e91bb14bd3231a4562b45cb0e33827b4e8f2de91d7ae5ed30e7` |

**Profile a (owner) — verify works, and copies the whole game up.**

| Check | Observed |
| --- | --- |
| `./run.sh stop p` then `./run.sh pick p a owner steam` | rc **0**, holders `oc-lib-owner-p.a` |
| "Verify integrity of game files" on LEGO Worlds, `content_log.txt` | `starting commit from "/library/steamapps/downloading/332310" to "/library/steamapps/common/LEGO Worlds" : 3 updated, 0 moved`, then `finished update … (BuildID 3833060)`; no error |
| Resulting layer | `./run.sh upper a` → `4.8G (30796 files)`; `lib-upper/common` holds LEGO Worlds, all Proton/SLR tool dirs, Steamworks Shared and a stray `common/Steam.dll`; **28828 files under `common`** |
| `real-snapshot` after the owner verify | still identical (S8 holds for the owner too) |
| Human step 10, last check (b sees the owner's newer build) | **not run** |

**Finding: the owner flow needs a consolidate step.** "Verify integrity" opens files read-write, so OverlayFS copied up the **whole** game and tool dirs into the owner's layer, not just the 3 repaired files (`4.8G` for a 3-file verify; the owner's upper is also a lower of every non-owner mount). The owner flow therefore needs a **consolidate** step: apply the owner's upper onto the real library while no slot holds it. This is the concrete evidence for the open item 7 ("who owns the library against the desktop's Steam") and becomes a named follow-up for T5 (phase-1 task doc, L9).

Also seen: before the gamepad stack was added, Sunshine's untagged pad node was owned by the desktop user (`0600`, group `input`), i.e. slot input visible to the desktop session (§Problems 7). Dangling images `616f6ed343ee` and `a0344a4728d4` were removed.

## Problems found and fixes

1. **A redirection error on a special built-in killed the setup shell.** The non-owner self-check `: > /library/steamapps/common/.oc-ro-probe` failed with `EROFS` and, because `:` is a special built-in, the shell exited with 1 before the intended `fail` message (the profile still refused to start, but with a misleading cause). Fix: run the probe in a subshell (`( : > … ) 2>/dev/null`).
2. **A profile started but vanished, and the pick reported "did not reach uid 1000".** The session stand-in had lost its final hold loop in an edit, so it exited right after writing its report, taking the pid namespace with it. Fix: the loop is back; the check itself (uid 1000 + `NoNewPrivs 1` + `CapBnd 0`) is what caught it, which is the T1 fail-closed behaviour working.
3. **Per-phase state.** Overlay uppers are append-only evidence but a phase needs a clean one; `reset <p>` renames `lib-upper`/`lib-work` to `<name>.<timestamp>` and starts empty ones, and `init` does the same for all profiles and rotates the holders dir. Nothing is deleted.
4. **`savedgames/` mkdir returned OK in a later phase** because the owner's update had created that directory in the committed layer, so the non-owner saw it already present and `makedirs(exist_ok=True)` was a no-op. Fix: the stand-in creates `savedgames-<mode>`, a name of its own, so the `EROFS` is observed every time.
5. **`du` on the state dir fails on `lib-work/work`** (owned by a host subuid, as T1 noted). The evidence uses `--exclude=work`.
6. **Real Steam exited immediately in the profile session (human step 5: `pick p b nonowner steam`).** `profile.log` showed `profile-steam: starting steam -gamepadui (nonowner library, DISPLAY=:0)` and no Steam process remained. Steam's `console-linux.txt` in profile b's HOME ended with `ReexecSteamLinux: re-launching steam in SteamRT runtime`, `steam-runtime-launcher-service[103]: E: Can't find session bus: Cannot spawn a message bus without a machine-id: Unable to load /var/lib/dbus/machine-id or /etc/machine-id: Failed...`, `srt-client-container[92]: E: Couldn't start subprocess launcher: Child process exited with code 69`, `ReexecSteamLinux: exiting`. Root cause: the slot session's `dbus-launch` bus lives in the session namespace P and its `DBUS_SESSION_BUS_ADDRESS` only in that environment, while a profile is a child namespace of R (T1 mechanism a) that never inherits it; and the base Arch image has no `/etc/machine-id` (`/var/lib/dbus/machine-id` is a dangling symlink to it), so libdbus autolaunch cannot create a bus either. Also `setlocale('en_US.UTF-8') failed` because the image had no generated `en_US.UTF-8` locale. Fix: `Containerfile` generates `/etc/machine-id` at image build (`dbus-uuidgen --ensure=/etc/machine-id`, linked by `/var/lib/dbus/machine-id`) and generates `en_US.UTF-8`; `profile-steam.sh` runs `exec dbus-run-session -- steam ...` so each profile gets its own session bus inside its private `/tmp` (never the slot's bus). T1 isolation is unchanged (only `/etc` image content and the profile-session command changed: `NoNewPrivs 1`, `CapBnd 0`, other profiles and host `/dev` still not visible, library still read-only). Verified without Steam in a throwaway container from the rebuilt image: `/etc/machine-id` is present and `dbus-run-session` exports a private `DBUS_SESSION_BUS_ADDRESS` on which `dbus-send ... ListNames` answers. **Human re-run after the rebuild** (the running slot p still uses the old image and scripts): `./run.sh stop p`, `./run.sh down p`, `LIBRARY=real ./run.sh up p`, `./run.sh pick p b nonowner steam` (all from `spikes/06-library-owner/`).
7. **Moonlight's on-screen gamepad did nothing in Steam (human step 6, real Steam as profile b in slot `oc-lib-owner-p`).** Root cause: `run.sh up` lacked the T3/T1 per-slot input stack. `SUNSHINE_PRELOAD`/`OC_SLOT_TAG` were not passed, so (a) Sunshine created an untagged uhid pad (`Phys=libvirtualhid/uhid/045e:0b20/3`) that matched none of the installed udev rule's slot entries; the pre-existing podstage `Sunshine*` rule took over (`nicolas:input 0600`), i.e. **when the input stack is missing the slot's pad is owned by and openable by the desktop session** (finding; the udev rule's catch-all only covers tagged `@oc-*` devices, and its per-slot groups are `oc-probe-p/q`, not `oc-lib-owner-p`); (b) the in-container broker started (the T1 entrypoint always starts it because `/run/oc-host-dev/input` is mounted) but exited at once with `/usr/local/bin/oc-input-broker: line 28: OC_SLOT_TAG: OC_SLOT_TAG not set`, so nothing was bound into the container's `/dev/input` (it did not exist). `OC_SLOT_GID` was also not passed: `/run/oc-ctl/groups` was `--init-groups` and Sunshine/Steam had groups `1000 983 992 995` (no slot gid). Fix: `run.sh up` passes the same stack as spikes 03/04/05: `SUNSHINE_PRELOAD=/usr/local/lib/oc-devtag.so`, `OC_SLOT_TAG` = `oc-probe-p`/`oc-probe-q` (reusing the installed rule's entries and existing host groups `oc-probe-p` 102002 / `oc-probe-q` 102003, container gids 2003/2004; no new rule, no group creation, no sudo), `OC_DEVTAG_DEBUG=1`, `OC_BROKER=1`, `OC_SLOT_GID=2003/2004`. The broker now stays up and binds only `@oc-probe-p/q` nodes into shared `/dev` (propagated to the session and to the profile namespace, T1 slave mounts); the host rule gives them `root:oc-probe-p/q 0660`, `LIBINPUT_IGNORE_DEVICE=1`, non-seat0; session and profile processes carry container gid 2003/2004 (host 102002/102003), so the profile's Steam (uid 1000, `NoNewPrivs 1`, `CapBnd 0`) can open them. A udev database entry is **not required** for Steam's own controller detection (spike 03's real Steam detected a broker-bound hot-plugged pad without udevd); `./run.sh udevdb p|q` adds the spike-05 libmanette workaround on demand and `setup-a.sh` writes the entries for nodes present at profile start. Verified without Steam in a throwaway container from the rebuilt image (name `oc-lib-owner-verify`, tag `oc-probe-p`, gid 2003; never slot p/q): broker log `watching /run/oc-host-dev for devices tagged '@oc-probe-p'`; a pad created with `oc-input-probe` under the preload had `Phys=spike06-verify/uhid@oc-probe-p`, host `stat` `root:oc-probe-p 660 /dev/input/event21 /dev/hidraw8`, `udevadm info` `OC_SLOT=oc-probe-p LIBINPUT_IGNORE_DEVICE=1 ID_SEAT=seat_opencon`, broker `+ /dev/input/event21`, `+ /dev/hidraw8`; `setpriv --reuid=1000 --regid=1000 --groups=1000,2003` opened it `open-ok`; `/run/oc-ctl/groups` `--groups=1000,995,992,983,2003`; profile `b nonowner launch` ran with `Groups: 1000 983 992 995 2003` (host `/proc/<pid>/status`: `… 102002`), its root `/dev/input` held only `event21 root:oc-probe-p`, and `/run/udev/data/c13:85` was written at profile start. The container was stopped (probe pad gone from the host); live slot p (old image) was not touched. **Human re-run** (needs the rebuilt image/scripts; the current slot p still runs the old container): `./run.sh stop p`, `./run.sh down p`, `LIBRARY=real ./run.sh up p`, `./run.sh pick p b nonowner steam` (from `spikes/06-library-owner/`), then confirm on the host and in the stream as in human steps 4 and 6.
8. **Real non-owner game launch failed in pressure-vessel on a read-only runtime `.ref` (human step 7, real Steam as profile b in slot `oc-lib-owner-p`, LEGO Worlds 332310 with Proton 11.0 + Steam Linux Runtime 4.0).** Pressing Play closed immediately; `console-linux.txt` showed `Command prefix for tool 4628710 "Proton 11.0-3" set to: ...` then `pressure-vessel-wrap[819]: E: openat(/library/steamapps/common/SteamLinuxRuntime_4/steamrt4_platform_4.0.20261110.268882/files/.ref): Read-only file system`, `Game Recording - game stopped [gameid=332310]` (plus harmless `gameoverlayrenderer.so wrong ELF class` lines). Root cause: the non-owner read-only `common/` overlay also froze the Steam tool directories: pressure-vessel opens/locks `.ref` in the runtime base and writes mutable runtime files under `SteamLinuxRuntime_*/var`; Proton also locks `Proton */dist.lock`. Fix: keep the read-only `common/` guarantee for every game directory and add a writable overlay only for Steam tool dirs listed from appmanifests by `tool-dirs.sh` (`Steam Linux Runtime ...`, `Proton ...` with `toolmanifest.vdf`, and appid 228980 `Steamworks Common Redistributables`; rule/limits in Mechanism), with `upperdir=<profile>/lib-upper/common/<tool>` and a separate work dir; and set `PRESSURE_VESSEL_VARIABLE_DIR=$HOME/.local/share/open-console/pressure-vessel` in `profile-steam.sh` only for nonowner so the ~620 MB mutable runtime copy lands in profile HOME instead of `lib-upper`. Owner mode, owner exclusivity and nonowner game-dir read-only are unchanged; `run.sh` also rotates `lib-tool-work` with the other per-phase state. Verified offline in a throwaway container from the rebuilt image against the real library read-only (§Evidence 7): RED `.ref` `EROFS`; GREEN `--verb=run -- sh -c 'echo ok-inside'` rc 0 with `0` errors, upper = one 0-byte `.ref` file (0 bytes), HOME = 620M runtime copy; Proton `dist.lock` FileLock OK (0-byte file); game dir write refused `EROFS`; `real-snapshot` before/after identical (`f87575d6…0e7`, `game dirs: 16`). No Steam client was run; slot p/q were not touched (a slot still running the old image needs the stop/down/up steps below). **Human re-run after `./run.sh build`** (from `spikes/06-library-owner/`): `./run.sh stop p`, `./run.sh down p`, `LIBRARY=real ./run.sh up p`, `./run.sh pick p b nonowner steam`, then Play LEGO Worlds; expected `console-linux.txt` without the `.ref` `Read-only file system` error, and human step 8 checks show only tool-dir lock files in `profiles/b/lib-upper/common`, no game files, and unchanged `real-snapshot`.

## Risks and remaining gaps

- **Owner update flow: verify/update copies the whole game up.** Real Steam verified as owner (`pick p a owner steam`, rc 0) and "Verify integrity" copied the entire game and tool dirs into `profiles/a/lib-upper` (`4.8G`, 28828 files under `common`) because Steam opens files read-write; the real library stayed identical. Without a consolidate step (apply the owner's upper onto the real library while no slot holds it) owner updates duplicate disk permanently. Named T5 follow-up in the phase-1 task doc (L9); also the open question of §Owner update flow item 7 (who writes the real library against the desktop's Steam).
- **Non-owner launched the real game and the real Steam did see the fixed input stack.** Steam Big Picture listed 12 apps from `/library`; LEGO Worlds (Proton 11 + SLR 4) launched and played with the Moonlight on-screen gamepad working in Steam and in the game; only tool-dir lock files copied up (`302M` upper: prefix + shader cache), `real-snapshot` identical before, during and after. Still **unverified**: the step-10 check that a non-owner sees the owner's newer build with real Steam (fake-library only, §Evidence 3), appmanifest churn and Steam complaints on a read-only `common/`, `downloading/` + apply in a non-owner, and games that write next to their binary.
- **Owner-committed layer as a lower** was measured only in the fake library: a 1 MiB file and small metadata. Real cases include a game updated in place and a removed file (whiteout in the owner's upper, honoured as a lower of the non-owner overlay) — the semantics are the standard OverlayFS ones, but a real update is untested.
- **The desktop's Steam writes the same real library** (`common/`, appmanifests) while slots may have it as a lower: OverlayFS does not support that. Not exercised here (no desktop Steam update during the run); it is the unresolved design question in "Owner update flow" item 7.
- **Holder expiry is the spike's model, not a rule**: holders left by a crashed slot block owner updates until something removes them; `ocd` must own that (T5).
- **One profile per session (S7) is not enforced by this spike**: two slots could pick the same profile (only the library lock is enforced). Slot q used profile `c` for that reason.
- **`common/` read-only blocks legitimate in-install writes; only Steam tool dirs are the exception.** Tool dirs chosen by `tool-dirs.sh` (manifest name families + `toolmanifest.vdf` marker, Steamworks appid 228980) are writable per profile, so their small lock/runtime files copy up there (and a future tool with a different manifest name/marker would fail `EROFS`; a game with a tool-like name AND `toolmanifest.vdf` could be wrongly included). Game directories remain read-only: legitimate in-install writes by a game still fail `EROFS`; a per-game writable overlay is the likely follow-up, not built.
- **Pressure-vessel mutable runtime copy in profile HOME:** with `PRESSURE_VESSEL_VARIABLE_DIR` under `$HOME/.local/share/open-console/pressure-vessel`, each non-owner launch leaves a ~620 MB runtime copy there (pressure-vessel GCs old ones next launch; verified 620M in HOME, 0 bytes in `lib-upper`); the product runner must set the variable too when launching games directly, otherwise that copy would land in `lib-upper/common/<tool>`.
- **Scratch left behind:** `spikes/.state/library-owner/` (~22 MB: fake library, profiles, archived upper dirs, `evidence.txt`, lower snapshots); the image `localhost/open-console-library-owner:spike` (2.42 GB); pre-existing dangling images (`616f6ed343ee`, `a0344a4728d4`, `81320333b186`) and `/tmp/oc-verify.cdM7jI` from earlier verification (the dangling images created by this change's rebuilds were removed). No slot or container is left by this change.

## Recommendation

Implement T5/T6 with:

1. **Read-only `common/` for every non-owner profile, with writable overlays only on Steam tool dirs** — a read-only overlay of the owner's committed layer over the shared library, mounted by the same per-profile setup that T1 already builds (mechanism a), checked before the drop; Steam tool dirs (`tool-dirs.sh`) get a small per-profile writable overlay and pressure-vessel's mutable dir points at profile HOME. This is the guarantee S5 needs and it keeps S8 literal: the real library is only ever a read-only lower.
2. **Owner mode reserved to profile A, with a library reservation** shared across slots (holder files outside the container, or `ocd`'s SQLite state with the same semantics): the owner start is refused while any other slot has the library mounted, before anything is stopped.
3. **The owner's upper as the committed layer** for everyone else, so updates are visible without touching the real library, and the lower is only changed while nothing has it mounted.
4. **Steam-side configuration as an addition, not the mechanism**: per-app "only update this game when I launch it" for non-owner profiles, so the client does not waste a download it can never apply.
