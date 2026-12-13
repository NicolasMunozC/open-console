# Spike 06 (phase 1): library owner and non-owner profiles over one Steam library

Date: 2026-12-13 (UTC) · Task: `odd/tasks/phase-1-remote-session.md` T3 (S5, S8) · Scripts: `spikes/06-library-owner/` · Builds on T1 (`docs/spikes/04-profile-mount.md`, `docs/adr/0002-profile-mount.md`) and the phase-0 finding "each sandbox's Steam updates the shared library on its own" (`docs/spikes/02-steam-sandboxes.md`)

## Result

With a fake library (no Steam, no game) the mechanism holds, on top of the T1 per-profile mount + pid namespace:

- **A non-owner profile launches an already-installed game without copying game files up.** In the T1 baseline the same launch copied the whole 1 MiB game file into the profile's upper; with `steamapps/common` mounted read-only in the non-owner profile every write to a game file fails `EROFS`, the profile's upper stays at 12–16 KB with **0 files under `common/`**, and the game file is still readable.
- **The owner profile updates.** Its writes land in the owner's own layer (`profiles/a/lib-upper`), the shared library (the overlay lower) stays byte-identical (mtime, size and sha256 of all 8 files, checked before and after every phase), and the next non-owner mount sees the new build.
- **The owner update is refused while another slot has the library mounted**: `pick` exits **6** and leaves the running slot untouched (phase-0 L27).

The three options the task names were evaluated: **Steam configuration alone is not a guarantee** (the fake appmanifest already declared the app fully installed, and the copy-up happened anyway); **read-only `steamapps/common` in the overlay is the guarantee**; **both** is the recommendation (the read-only mount enforces, Steam's per-app update setting only reduces the attempts and the error surface). Real Steam as B and A is **not** run here: the exact steps for Nicolas are below, with the expected output of every check.

**Specs covered.** **S5** (only the owner profile updates the shared library; other profiles never update it): enforced by the mounts plus two refusals — a non-owner may not use owner mode (rc 7) and the owner may not update while anyone else holds the library (rc 6) — and observed in sections 2–5; the real-Steam confirmation is the human run. **S8** (the desktop is sacred, the real Steam library is only ever a read-only lower layer): the shared library was unchanged (mtime, size, sha256) after every phase, including the owner's update, and nothing in the run touched the desktop — headless slots, no Steam on the host, the library mounted read-only.

## Setup

Image `localhost/open-console-library-owner:spike`, `FROM localhost/open-console-profile:spike` (T1), which is `open-console-input` (T3) over `open-console-steam` (T2). It replaces T1's `oc-profile`, the mechanism-a setup and the profile session stand-in, and adds the real-Steam session:

| File | Purpose |
| --- | --- |
| `Containerfile` | Thin layer over the T1 image; installs the four files below, keeps T1's `oc-slot-root`, `oc-slot-session`, broker, `oc-devtag.so` |
| `oc-profile` | In-container root tool: `pick <name> <open\|owner\|nonowner> <launch\|update\|steam>`, `stop`, `status`. T1's fail-closed logic (rc 2/3/4/5) plus the library modes, the owner-only rule (rc 7) and the exclusivity rule (rc 6) |
| `setup-a.sh` | T1's mechanism a (own `/proc` with podman's masks moved over it, own `/tmp` and `/dev/shm`, privileged views detached, ready handshake, drop to uid 1000) plus the library mount(s) of the chosen mode and two self-checks of the mode's promise |
| `profile-game.sh` | The profile session stand-in (uid 1000, `NoNewPrivs 1`, `CapBnd 0`). Reads the installed game, then performs the writes a game or Steam would perform and records the exact errno of each in `$HOME/.oc-game/report.txt` (host: `spikes/.state/library-owner/profiles/<p>/home/.oc-game/report.txt`) |
| `profile-steam.sh` | The real-Steam session for the human steps (same view, `steam -gamepadui`, seeds `libraryfolders.vdf` with `/library` once) |
| `run.sh` | `build`, `init`, `init-human`, `up p\|q`, `down`, `pick`, `stop`, `status`, `report <p>`, `upper <p>`, `lower p`, `holders`, `reset <p>`, `real-snapshot` |
| `evidence.sh` | The whole run below; writes `spikes/.state/library-owner/evidence.txt` |

Two probe slots (`oc-lib-owner-p`, base port 49289; `oc-lib-owner-q`, 49389) share **one** profile store, **one** library and **one** holders dir, so "another slot has the library mounted" is observed for real, not simulated. Each slot is the T1 slot: `podman run --init --userns=keep-id --user 0 --security-opt no-new-privileges --cap-add SYS_ADMIN --device nvidia.com/gpu=all --device /dev/uhid --network=pasta --shm-size=1g`, with `/dev` (ro), the profile store, the library (ro) and the holders dir bind-mounted. Sunshine, labwc, Xwayland and PipeWire run as in T1; no client is needed for the fake-library run.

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
```

- **The owner's upper is the committed layer.** A's updates land in `profiles/a/lib-upper`, never in the real library, so S8 holds even while the owner updates. Every non-owner mount adds it as the **first** lower, so a non-owner sees the owner's builds over the immutable base.
- **Game files are read-only for non-owners by mount, not by permission.** All profiles share uid 1000, so permissions cannot separate them (T1 finding). The read-only overlay on `common/` makes every write — modify, create, delete, mkdir — fail with `EROFS` for anything the profile runs, at any uid.
- **Only `common/` is frozen.** `compatdata/`, `shadercache/`, `downloading/`, `appmanifest_*.acf` and `libraryfolders.vdf` stay writable in the non-owner profile, because Steam writes them on every launch; they copy up into the profile's own upper (small files; see the disk note under risks).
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

- **pressure-vessel / Steam runtime:** Steam's runtime container creates its own user and mount namespaces inside the profile namespace (it worked in rootless Podman in phase 0); with `common/` read-only, anything the runtime wants to write inside `common/SteamLinuxRuntime*` fails. First launch may fail; the profile log and `Steam/logs/` will say so.
- **`appmanifest_*.acf` and `steamapps/` metadata:** Steam rewrites appmanifests (StateFlags, `BytesToDownload`, `LastUpdated`) and its own `libraryfolders.vdf` copy on launch. In a non-owner profile those writes copy the small files into that profile's upper and may leave Steam believing the app is not fully installed. Verify in the real run; the read-only `common/` mount must not be extended to the appmanifests, or Steam stops listing the game.
- **`downloading/` then apply:** a non-owner Steam can download a whole update into its writable `downloading/` and only fail when moving files into `common/` (observed in the fake library: chunk OK, apply `EROFS`). That is wasted bandwidth and disk, and Steam may surface an error. Per-app "only update when launched" narrows it; the mount is what prevents the library from changing.
- **`shadercache/` and `compatdata/`:** writable, so the first write copies the shared file into the profile's upper (phase 0 measured 0.6 GB shadercache and 1.6 GB compatdata per slot). If that is too much, the next step is to mount per-profile empty dirs over both instead of copying the shared ones; not built.
- **Games that write next to their binary** (portable configs, logs, launchers, some Windows games under Proton reaching the install dir through `Z:`) get `EROFS`. A per-game read-write overlay on `common/<Game>/` would cover it; not built.
- **Steam UI actions that need a writable install:** "Verify integrity", "Move install folder", "Uninstall" and applying a queued update will fail in a non-owner profile. They should be hidden or explained in the launcher (T6).
- **Licenses are separate from library ownership:** Steam only lists and launches apps the signed-in account owns (or that are family-shared). If B does not own the game it appears as not installed even though the files are there; this is why the launch check needs a game B owns.
- **The desktop's Steam as a second writer of the lower** (see the open item above).
- **Disk:** a non-owner upper now grows only with `compatdata`, `shadercache`, `downloading/` and appmanifests; the phase-0 18 GB case is removed by the read-only `common` (observed: 12–16 KB for a launch, 8 KB for a refused update, instead of 1.1 MB+ per game file).

## Human steps (needs Nicolas at the PC; no result from these is claimed here)

Everything runs from `spikes/06-library-owner/`. **Preconditions:** the phase-0 signed-in homes still exist (`spikes/.state/steam-a/home`, `steam-b/home`, ~6 GB together) and the real library is `~/.local/share/Steam/steamapps` (~20 GB, only ever mounted read-only). Only slot p is used; slot q must be down.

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

5. **Pick B (non-owner) and start its Steam.**
   `./run.sh pick p b nonowner steam` → `[oc-profile] profile b running (mode nonowner, action steam): init pid <n>`; `./run.sh status p` → `library holders: oc-lib-owner-p.b`.
   `./run.sh report b` will not exist for Steam; read the profile log instead:
   `podman exec -u 0 oc-lib-owner-p cat /run/oc-ctl/profile.log` → `profile-steam: starting steam -gamepadui (nonowner library, DISPLAY=:0)` and, first time only, `seeded libraryfolders.vdf with /library`.

6. **Watch it.** Pair Moonlight (add host manually as `<host-lan-ip>:49289`; PIN at `https://127.0.0.1:49290`, credentials `slot`/`slot`) and stream the desktop app. Expected: labwc's output with Steam's Big Picture window, already signed in as the phase-0 B account.

7. **Launch the installed game as B.** Example: **LEGO Worlds** (appid 332310, installed, Proton). In the stream: Library → LEGO Worlds → Play. If B does not own it, `ls -1 ~/.local/share/Steam/steamapps/common` gives the installed list; any game B owns works.

8. **Checks after B ran (all of them matter):**
   - `find spikes/.state/library-owner/profiles/b/lib-upper/common -type f | wc -l` → `0`.
   - `find spikes/.state/library-owner/profiles/b/lib-upper -maxdepth 2 | head` → only `./`, `./common`, `./appmanifest_*.acf`, `./compatdata`, `./shadercache`, maybe `./downloading` — **no** `./common/<Game>`.
   - `./run.sh upper b | head -1` → `upper b: <size> (<n> files)`; expected well under 1–2 GB (it grows only by the Proton prefix, shader cache and game downloads), versus 5–10 GB if game files had been copied.
   - `./run.sh real-snapshot` → identical to step 2 (same `common bytes`, same `fingerprint`).
   - Steam log, for the record: `grep -iE 'error|fail|read-only' spikes/.state/library-owner/profiles/b/home/.local/share/Steam/logs/content_log.txt | tail` → expected: at most update/verify complaints about a read-only file system. Nothing there means Steam never tried to write `common/`.

9. **Switch to A (owner) and update.**
   `./run.sh stop p` → `profile b stopped`; `./run.sh pick p a owner steam` → rc 0 (the exclusivity check passes: no other holder).
   In the stream: Library → pick a game with a pending update (or "Verify integrity of game files" as a stand-in for an update) → let it run.

10. **Checks after A's update:**
    - `./run.sh upper a | head -1` → the owner's layer is now large; `find spikes/.state/library-owner/profiles/a/lib-upper/common -maxdepth 1` → `./common/<Game>` entries, i.e. the update landed in the owner's layer.
    - `./run.sh real-snapshot` → identical to step 2: the real library was **not** written, even by the owner (S8).
    - `grep '"buildid"' spikes/.state/library-owner/profiles/a/lib-upper/appmanifest_<appid>.acf` versus `grep '"buildid"' ~/.local/share/Steam/steamapps/appmanifest_<appid>.acf` → the owner's build is the newer one.
    - `./run.sh stop p`, `./run.sh pick p b nonowner steam` (or the fake check `./run.sh pick p b nonowner launch`): B now reports the owner's newer build; `find spikes/.state/library-owner/profiles/b/lib-upper/common -type f | wc -l` is still `0`.

11. **Cleanup:** `./run.sh stop p`, `./run.sh down p`; the state (including both copied homes and `evidence.txt`) stays in `spikes/.state/library-owner/` and is gitignored.

If any of the expected values does not appear, stop and report: the interesting failures are (a) Steam refusing to launch in non-owner mode (pressure-vessel), (b) `common/` files appearing in `profiles/b/lib-upper`, (c) `real-snapshot` changing.

## Problems found and fixes

1. **A redirection error on a special built-in killed the setup shell.** The non-owner self-check `: > /library/steamapps/common/.oc-ro-probe` failed with `EROFS` and, because `:` is a special built-in, the shell exited with 1 before the intended `fail` message (the profile still refused to start, but with a misleading cause). Fix: run the probe in a subshell (`( : > … ) 2>/dev/null`).
2. **A profile started but vanished, and the pick reported "did not reach uid 1000".** The session stand-in had lost its final hold loop in an edit, so it exited right after writing its report, taking the pid namespace with it. Fix: the loop is back; the check itself (uid 1000 + `NoNewPrivs 1` + `CapBnd 0`) is what caught it, which is the T1 fail-closed behaviour working.
3. **Per-phase state.** Overlay uppers are append-only evidence but a phase needs a clean one; `reset <p>` renames `lib-upper`/`lib-work` to `<name>.<timestamp>` and starts empty ones, and `init` does the same for all profiles and rotates the holders dir. Nothing is deleted.
4. **`savedgames/` mkdir returned OK in a later phase** because the owner's update had created that directory in the committed layer, so the non-owner saw it already present and `makedirs(exist_ok=True)` was a no-op. Fix: the stand-in creates `savedgames-<mode>`, a name of its own, so the `EROFS` is observed every time.
5. **`du` on the state dir fails on `lib-work/work`** (owned by a host subuid, as T1 noted). The evidence uses `--exclude=work`.

## Risks and remaining gaps

- **Real Steam unverified** in every mode (pressure-vessel, appmanifest churn, `downloading/` + apply, games writing next to their binary). Steps above; no result claimed.
- **Owner-committed layer as a lower** was measured only in the fake library: a 1 MiB file and small metadata. Real cases include a game updated in place and a removed file (whiteout in the owner's upper, honoured as a lower of the non-owner overlay) — the semantics are the standard OverlayFS ones, but a real update is untested.
- **The desktop's Steam writes the same real library** (`common/`, appmanifests) while slots may have it as a lower: OverlayFS does not support that. Not exercised here (no desktop Steam update during the run); it is the unresolved design question in "Owner update flow" item 7.
- **Holder expiry is the spike's model, not a rule**: holders left by a crashed slot block owner updates until something removes them; `ocd` must own that (T5).
- **One profile per session (S7) is not enforced by this spike**: two slots could pick the same profile (only the library lock is enforced). Slot q used profile `c` for that reason.
- **`common/` read-only also blocks legitimate in-install writes** (see the Steam risks); a per-game writable overlay is the likely follow-up, not built.
- **Scratch left behind (no deletions performed):** `spikes/.state/library-owner/` (~22 MB: fake library, profiles, archived upper dirs, `evidence.txt`, lower snapshots); the image `localhost/open-console-library-owner:spike` (2.41 GB); the four superseded dangling images of this image's earlier builds (`podman rmi 05bdf501b110 09f5cd39356a 9cf45ae842db 791995304ad4`); `/tmp/t3-evidence-run*.log`. Both slots were stopped (`--rm`), no container is left.

## Recommendation

Implement T5/T6 with:

1. **Read-only `common/` for every non-owner profile** — a read-only overlay of the owner's committed layer over the shared library, mounted by the same per-profile setup that T1 already builds (mechanism a), checked before the drop. This is the guarantee S5 needs, and it keeps S8 literal: the real library is only ever a read-only lower.
2. **Owner mode reserved to profile A, with a library reservation** shared across slots (holder files outside the container, or `ocd`'s SQLite state with the same semantics): the owner start is refused while any other slot has the library mounted, before anything is stopped.
3. **The owner's upper as the committed layer** for everyone else, so updates are visible without touching the real library, and the lower is only changed while nothing has it mounted.
4. **Steam-side configuration as an addition, not the mechanism**: per-app "only update this game when I launch it" for non-owner profiles, so the client does not waste a download it can never apply.
