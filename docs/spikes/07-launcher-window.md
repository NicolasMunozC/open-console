# Spike 07: launcher and game sharing screen and pad in a slot

Date: 2026-12-24 (UTC) · Task: `odd/tasks/phase-1-remote-session.md` T6a (S4, S9, S13; S8) · Scripts: `spikes/07-launcher-window/`

Inside a product-shaped slot (container over `localhost/open-console:dev`, real root entrypoint, session mount+PID namespace, profile helper `oc-profile pick`, profile mount+PID namespace), headless `labwc` 0.20.3 + Xwayland runs a fullscreen WebKitGTK launcher in the session and synthetic game/Steam windows in the profile namespace. No Steam, GPU, Moonlight, host `/dev/uhid` or host input device was used.

## Result

| Point | Status | Short evidence |
| --- | --- | --- |
| 1. Launcher has focus after start without any input event | **met, with one slot requirement** | Launcher is active and fullscreen at `own_done=+335 ms`, WebKit `first-frame=+701 ms`, GTK `focus-in`/`is-active=1` and page `document.hasFocus()=true`, with no pad/keyboard event. **Requirement:** headless labwc with `WLR_LIBINPUT_NO_DEVICES=1` exposes no `wl_seat` keyboard capability, so without a held virtual keyboard device the compositor marks the toplevel `activated=1` but GTK/WebKit report `active=0`/`hasFocus=false`. Holding one `zwp_virtual_keyboard_manager_v1` device (no key events) fixes it. No `rc.xml` rule was needed. |
| 2. Game window comes to the front when it appears | **met (synthetic, arbitrary class and native Wayland)** | X11 `Steam` splash, game splash, game main `LEGO Worlds`, `steamwebhelper` dialog, game dialog, a window appearing at **+30.1 s**, arbitrary-class `MyGame` and wrapper-launched `WrappedGame` each became active when mapped; focus returned to the previous/main window when each closed. A native Wayland `steam_app_332311` game (`xdg_toplevel`) came to the front too. Default labwc auto-focus; no injected input or rule. |
| 3. Launcher learns appear / focus / disappear; source-neutral game identity | **met; source-neutral mechanism tested and recommended** | `zwlr_foreign_toplevel_manager_v1` v3 delivered `toplevel`, `app_id`, `title`, `state` (activated/fullscreen), `done` and `closed` for every window. Control is source-neutral: **every non-launcher (non-helper) toplevel is a game window**, not only `steam_app_<appid>`; `MyGame` (arbitrary class) and `WrappedGame` both got `class=game hint=other` and full chord/return behaviour. Steam prefixes are logged only as a diagnostic `hint` (`steam-own`, `steam-appid`) and never used for decisions. A launch-marker process watcher in the profile PID namespace recorded the launched game process (`event=game-start pids=201 count=1`) after its wrapper exited early, and `event=game-end` on `kill -9`, with no Steam name and no environment-token inheritance. |
| 4. Launcher returns to the front when the game ends | **met, normal and crash** | On `SIGTERM` (X11 main) and `kill -9` (X11 and native Wayland) the game windows closed and the launcher became active again; also when the launcher had restarted hidden and then the game was `kill -9`'d. Session PID and labwc PID unchanged, container stream session stayed alive. |
| 5. Pad combination brings launcher over game and back | **met (event-only fake pads)** | `SELECT + START` (evdev 314 + 315, re-armed after both release) invoked `zwlr_foreign_toplevel_handle_v1.activate(seat)` on the launcher, then on the last game handle. Worked over X11, arbitrary-class `MyGame`/`WrappedGame` and native Wayland main windows and from a hot-plugged pad. Guide/BTN_MODE (316) was not in the spike-05 Moonlight capture, so the chord avoids it. |
| 6. Launcher never reacts while game is in front; game gets input; compare ignore vs `EVIOCGRAB`; hotplug | **focus-based ignoring proved; `EVIOCGRAB` kernel part unproven** | While the game was active, A and D-pad wrote `pad: ignored` with zero `ui: nav` lines, while the game log received A/hat/chord. Pads created after launcher start (`/dev/input/event90`, then `event91`) were picked up and worked. With no kernel grab, when the launcher was active the game **also received** the launcher's A press; this is why the recommendation is `EVIOCGRAB` only while the launcher is in front over a game. Fake regular event files cannot exercise the evdev ioctl (logged `fake=1, EVIOCGRAB not exercised`), so kernel exclusivity/release remains to check with a real pad. |
| 7. Launcher can be restarted after a crash without disturbing game/session | **met** | `kill -9` launcher while a game was active; the session supervisor restarted it in 0.3 s. It enumerated the existing toplevel before mapping, stayed hidden, saw the active game, kept ignoring non-chord input, and answered the chord. Game PID, session PID and labwc PID unchanged. Repeated with the native Wayland game. |

## Setup

| File | Purpose |
| --- | --- |
| `Containerfile` | Multi-stage over `localhost/open-console:dev`. Builder installs `gcc`, `pkgconf`, `webkit2gtk-4.1`, `gtk3`, `wayland-protocols`; final only adds `webkit2gtk-4.1` and our binaries/scripts, replaces `/usr/local/bin/oc-slot-session` with the spike session. |
| `launcher.c` | Minimal WebKitGTK fullscreen Wayland window + `wlr-foreign-toplevel-management` client + evdev/fake-pad reader. Source-neutral control: `open-console-launcher` is the only special toplevel; everything else is `class=game` (Steam names are only a diagnostic `hint`). Runs as uid 1000 in the session namespace. |
| `vkbd-hold.c` | Holds one `zwp_virtual_keyboard_manager_v1` device open (no keymap/key events) so headless labwc advertises the keyboard seat capability. |
| `testwin.c` | Synthetic GTK game/Steam window: Xwayland (`DISPLAY=:0`) or native Wayland, app_id/class, title, size, delay, hold, dialog hint; optional fake-pad reader logging received events. |
| `procwatch.py` (`oc-procwatch`) | Source-neutral launch process watcher in the profile PID namespace: snapshots `/proc` PIDs when a launch marker appears, reports new PIDs as `game-start`, and reports `game-end` after they disappear (0.3 s debounce). |
| `test-wrapper.sh` (`oc-test-wrapper`) | Simulates a source adapter/launcher script: `setsid "$@" &` then exits immediately, leaving the game reparented without a wrapper. |
| `wlr-foreign-toplevel-management-unstable-v1.xml`, `virtual-keyboard-unstable-v1.xml` | Protocol XML copied from wlroots 0.20.3 (matching labwc 0.20.3 / wlroots 0.20.3). |
| `spike-session.sh` | Product session stand-in: real headless labwc + Xwayland, dummy PipeWire/pulse sockets, virtual-keyboard holder, launcher restart supervisor (0.3 s backoff). |
| `check.py` | One check script; prints `PASS`/`FAIL` for every point and exits non-zero on failure. |
| `run.sh` | Builds the image, starts the slot container with host fixture state/profiles/fake library, runs `check.py`, removes container and image. `./run.sh` is the single rerun command. |

Exact product shape: container `--userns=keep-id --user 0 --security-opt no-new-privileges --cap-add SYS_ADMIN --init --network=none`, env `OC_CONSOLE=7`, `OC_PORT=29589`, `OC_SLOT_TAG=oc-console-7`, `OC_SLOT_GID=2017`, mounts `/var/lib/oc-slot`, `/run/oc-profiles`, `/run/oc-library:ro`, `/run/oc-host-dev:ro`. Optional env `WLR_RENDERER=pixman` (no GPU in this slot). Profile game processes were started with the same `nsenter --mount=/run/oc-ctl/profile.mnt --pid=/run/oc-ctl/profile.pidns` + `setpriv --reuid=1000 --regid=1000 ... --inh-caps=-all --bounding-set=-all --no-new-privs` + clean env as `oc-profile launch` (uid 1000, `HOME=/home/player`, `OC_PROFILE=a`, `DISPLAY=:0`, `WAYLAND_DISPLAY=wayland-0`, `XDG_RUNTIME_DIR=/tmp/xdg-player`).

### labwc configuration and protocol use

No `rc.xml` rules were used: labwc 0.20.3 defaults already activate newly mapped views (including dialogs) and refocus the topmost previous view on unmap, which covers points 2 and 4. Headless env: `WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman`; output mode 1920×1080 via `wlr-randr`.

Protocols:
- `zwlr_foreign_toplevel_manager_v1` v3: bind manager + `wl_seat`; handle events `toplevel`, `title`, `app_id`, `state`, `done`, `closed`, `parent`; requests `activate(seat)` on self (fallback after first map and for chord) and on the last game handle (chord back). The launcher also uses the handle state to know which window is in front and whether any game window exists before deciding to map its own window (point 7).
- `zwp_virtual_keyboard_manager_v1` v1: session holds one virtual keyboard device open without sending key/modifier events. This is required for GTK/WebKit keyboard focus in headless labwc (a labwc/session configuration requirement for T6d, not an input injection).
- GTK3 + WebKitGTK 4.1 `xdg_toplevel` fullscreen window; no `WEBKIT_*` flags needed in this no-GPU run. On the real GPU slot, spike 05 already proved Wayland WebKitGTK without flags.

### Source-neutral game recognition (S13)

Three options were evaluated:

1. **Steam-name matching (`steam_app_<appid>`, `Steam`, `steamwebhelper`) as the gate — rejected.** It is useful as a diagnostic hint and distinguishes synthetic Steam windows, but it misses any manually added or non-Steam game (`MyGame`, `WrappedGame` both got `hint=other`) and couples control to one source's naming. `wlr-foreign-toplevel-management` has no PID and no window type, only `app_id`, `title`, `state` and `parent`.
2. **Source-neutral toplevel rule — implemented and tested.** Every toplevel that is not the launcher (and, if future sources add tray/overlay helper windows, not in an explicit helper list) is a game window for focus/chord/return/hide decisions. `MyGame` (arbitrary X11 class) and `WrappedGame` behaved as full games: launcher ignored pad while they were active, chord raised the launcher over them and returned, and their normal/crash end returned the launcher. Steam's own splash/dialog windows are also treated as foreground game windows — during a Steam game the launcher stays behind until all of them close, which is the desired behaviour.
3. **Launch process tracking in the profile PID namespace — implemented and tested.** `oc-procwatch` starts before a launch, waits for a launch marker, snapshots the profile PID namespace `/proc`, then reports new PIDs as `event=game-start` and their disappearance as `event=game-end`. Tested with `WrappedGame` launched by `/usr/local/bin/oc-test-wrapper` (which `setsid`s the game and exits immediately, `wrapper_rc=0`): watcher saw `event=game-start pids=201 count=1` after the wrapper was gone, and `event=game-end` after `kill -9`. Because it snapshots PIDs instead of relying on an inherited environment token, it also covers a game spawned by an already-running daemon (warm Steam/Proton or another source's daemon), where a token passed on the launch request would not reach the game process. Caveat: unrelated helper processes started in that profile after the launch marker would count as part of the game; in a dedicated one-game-per-profile slot that is acceptable and can be narrowed by tracking descendants/session if needed.

**Recommended one mechanism for any source:** a **per-launch baseline process watcher inside the profile PID namespace** (authoritative start/end, independent of names, wrapper lifetime and daemon mediation) combined with the **source-neutral "any non-launcher/non-helper toplevel is a game window"** rule for which window is in front. The launcher/Rust side consumes `game-start`/`game-end` plus foreign-toplevel events; it never parses Steam names for control. Steam's app_id/class is only an optional quiet source hint/diagnostic.

## Evidence (observed)

All checks in a clean run (`./run.sh`, 47 s including the 30 s late window):

```
PASS: point 1: active app_id=open-console-launcher fullscreen=True webkit_first_frame=True gtk_focus=True no_input=True (show=+321ms, own_done=+335ms, first_frame=+701ms, focus=+335ms)
PASS: profile pick a ([oc-profile] no active profile
[oc-profile] profile a running: init pid 376)
PASS: profile a active ({'profile': 'a', 'running': True, 'session_ready': True, 'busy': False})
PASS: launcher learns Steam splash appears/focus/closes (foreign-toplevel app_id=Steam)
PASS: game main runs as profile uid 1000 (uid=1000 HOME=/home/player OC_PROFILE=a DISPLAY=:0 WAYLAND_DISPLAY=wayland-0 XDG_RUNTIME_DIR=/tmp/xdg-player)
PASS: Steam source hint kept diagnostic only (control class=game) (hint=steam-own)
PASS: launcher ignores non-chord pad while game front and game receives it (launcher_nav_delta=0 game_got_A_and_hat)
PASS: chord brings launcher over running game (SELECT+START, grab wanted while launcher front)
PASS: game received chord event too (focus-based sharing)
PASS: focus-only comparison: game also sees launcher navigation (both readers on fake node; EVIOCGRAB kernel check is a gap)
PASS: hotplugged pad ignored while game front
PASS: hotplugged pad chord toggles launcher/game
PASS: point 5: SELECT+START chord raises launcher over game and returns to game (event-only pads)
PASS: point 6: launcher ignored A/hat while game front, game received all; focus-only proved, EVIOCGRAB kernel exclusivity untested without real evdev
PASS: restart after crash keeps game active and launcher hidden (launcher 51->159, game pid [631, 632], session 45)
PASS: restarted launcher tracks game and answers chord
PASS: late game window (30 s) came to front and returned focus to main (LEGO Late activated at +30.1s)
PASS: normal game end returns launcher to front without session loss (SIGTERM game main)
PASS: native Wayland game window comes front in profile namespace (native Wayland xdg_toplevel)
PASS: kill -9 game returns launcher to front; hidden restart recovers; session survives
PASS: source-neutral arbitrary-class game is treated as the game window (MyGame class=game hint=other; chord toggled and normal end returned launcher)
PASS: early-exit wrapper: watcher sees game process after wrapper exits (wrapper_rc=0 watcher_log=event=watch-start ... | event=launch-go baseline=... | event=game-start pids=201 count=1)
PASS: early-exit wrapper: watcher sees game end on kill, launcher returns (event=game-end after WrappedGame SIGKILL)
PASS: launcher learned appear/focus/disappear for Steam, arbitrary-class and wrapped games (missing=[]; all non-launcher toplevels class=game; hints diagnostic only)
PASS: point 2: X11 splash, game splash, game main, Steam dialog, game dialog, 30 s late window, arbitrary-class MyGame and wrapper-launched WrappedGame each activated when shown; native Wayland game also came front
PASS: point 3: wlr-foreign-toplevel-management delivered app_id/title/state/closed for all windows; control is source-neutral (any non-launcher/helper toplevel is game), Steam names only diagnostic hint; baseline process watcher in profile namespace sees wrapper-launched game start after wrapper exit and end on kill
PASS: point 4: launcher came to front on SIGTERM and on kill -9 (X11 and native Wayland), also after hidden restart; session/labwc pids unchanged
PASS: point 7: launcher killed twice (-9), restarted by supervisor hidden while games kept running; game/session PIDs unchanged; chord still worked after restart
ALL CHECKS PASSED (31 checks)
```

Key measurements:

| Metric | Observed |
| --- | --- |
| Start log → launcher shown / own handle done / GTK focus | **+321 ms / +335 ms / +335 ms** |
| Start log → WebKit page `first-frame` | **+701 ms** |
| Check script total (includes 30 s late window) | **47 s**, 31 checks |
| Image | `localhost/open-console-launcher-window:spike7` = 2,467,722,018 B; base `localhost/open-console:dev` = 2,129,337,451 B; **+338 MB** (WebKitGTK runtime) |
| Launcher restart after `kill -9` | supervisor restarts after 0.3 s; new process hidden and tracking existing game by first `init-done` |
| Tag / UID | synthetic game `uid=1000`, `HOME=/home/player`, `OC_PROFILE=a`; session/labwc PIDs stable |

### Focus-only vs `EVIOCGRAB` comparison

- **Focus-based ignoring (no grab; tested):** launcher reads the pad, drops non-chord input while a game is active, and only handles navigation when it is active. Game receives every event including the chord; while the launcher is active the game **still receives** the launcher's A/hat events because both readers have the node open. On a running game that means double input (launcher navigates and game reacts).
- **`EVIOCGRAB` while launcher is in front over a game (implemented, kernel effect unproven here):** `ioctl(EVIOCGRAB, 1)` on the pad fds when launcher is active and a game toplevel exists; release immediately when returning focus to the game. While the game is front the launcher does not grab, so the game gets all input; the launcher only passively watches for the chord. Kernel rejection of other readers, automatic release on launcher death, and first-event delivery after ungrab must be checked with a real evdev pad.
- **Recommendation:** use `EVIOCGRAB` only while the launcher is active and a game exists (and release on game focus or launcher exit); keep passive read for the chord while the game is active. Keep the chord rare (SELECT+START) and configurable if a real game reacts to it.

## Problems and limits

1. **Headless `wl_seat` has no keyboard capability.** With `WLR_LIBINPUT_NO_DEVICES=1` and no physical/virtual input device, `wl_seat` advertises no keyboard capability. Foreign-toplevel reports `activated=1`, but GTK reports `gtk_window_is_active()==0` and WebKit reports `document.hasFocus()==false`; the launcher never receives real keyboard focus. One held `zwp_virtual_keyboard_manager_v1` device fixes it without sending input. T6d must start such a holder (or configure an equivalent input device) before the launcher.
2. **Real evdev/`EVIOCGRAB` untested.** Per T6a limits, virtual pads were fake regular `/dev/input/event90/91` files written with real `struct input_event` records inside the container; no host `/dev/uhid` or `/dev/uinput` device was created. Launcher gamepad detection uses `EVIOCGNAME`/`EVIOCGBIT` for real char devices and skips ioctls for fake files. Hotplug works via directory polling (100 ms), not inotify; real udev/device numbers/reuse from the product broker were not re-exercised.
3. **Source-neutral process tracking limits.** The baseline watcher sees any new process in the dedicated profile namespace after the launch marker; a real product integration should place the marker immediately around the launch request and either keep one active game per profile or track descendants/session. An inherited environment token is weaker: warm Steam/another daemon spawns the game and does not inherit the launch request's environment, so the baseline snapshot was chosen instead. Real Proton/Steam processes may also spawn helpers during the game; in a one-game profile they still belong to that game's lifetime. Steam's own window names remain a diagnostic only; real Steam's helper window list (if a source ever needs to hide helper UI from the game) is not verified.
4. **No GPU, real Moonlight or real 30 s Steam boot.** Launcher rendered WebKitGTK with pixman/software; spike 05 covers NVIDIA Wayland. Moonlight's actual on-screen pad path (Sunshine uhid → host rule → broker bind) and Guide button availability were not exercised here; chord uses only buttons confirmed in spike 05's raw capture.
5. **`wl_display` restart and multi-seat** were not tested; single seat `seat0`, one launcher, one game profile. Window contents/pixels were not screenshotted in this spike (focus/state/logs only); spike 05 covered full-screen pixels.

## What Nicolas must check on the PC

1. With a real game from Steam and a manual/non-Steam game (arbitrary class) plus a wrapper that exits early, confirm the launcher treats the arbitrary window as the game and that the baseline process watcher sees game start/end (especially when a warm Steam daemon or another source daemon spawns the game, where an env token would fail).
2. With the Moonlight on-screen pad, confirm SELECT+START reaches the slot as key 314+315 (and whether Guide 316 is available); test the chord over a running game and back, and confirm the game does not react to SELECT+START.
3. Confirm `EVIOCGRAB` on the real Moonlight pad: launcher receives input while grabbing and the game does not; after ungrab the game receives the next event; killing the launcher releases the grab.
4. Confirm a pad hot-plugged after the launcher starts works while a game is running, and that the 0.3 s launcher supervisor restart leaves the stream/Steam/game uninterrupted.
5. Confirm the virtual keyboard holder (or equivalent) in the real slot gives the WebKit launcher keyboard focus without sending any key event, and check that on the real GPU WebKitGTK renders fullscreen as in spike 05.

## Recommendation for T6c/T6d

- **T6c (Rust launcher):** own the Wayland connection and `zwlr_foreign_toplevel_manager_v1` v3 (`app_id`, `title`, `state`, `done`, `closed`, `activate(seat)`); keep the launcher hidden until it has enumerated existing toplevels (restart-safe). Do not gate on Steam names: treat every non-launcher/non-helper toplevel as the game window, and consume source-neutral `game-start`/`game-end` events from the per-launch baseline process watcher (via the slot/launcher socket, T6b). Keep Steam's `steam_app_<appid>` only as an optional diagnostic hint. Own pad reading in Rust evdev with hotplug, `EVIOCGRAB` only while launcher is active over a game, passive chord watch while game active, and SELECT+START arming on both released. The page only sees navigation/events, never Wayland/evdev/socket.
- **T6d (console image/session):** start a persistent virtual keyboard device (no key events) alongside labwc, and supervise the launcher with 0.3 s backoff in its own process group so a crash leaves labwc/Sunshine/profile sessions untouched; do not rely on an `rc.xml` hack for default auto-focus unless later testing shows a needed rule. The profile helper/`ocd` should run the source-neutral baseline watcher in the profile PID namespace from launch marker to game end and send its events to the launcher; Steam/non-Steam differences stay in launch adapters, not in window recognition.

## Cleanup and disk

- `spikes/07-launcher-window/run.sh` builds `localhost/open-console-launcher-window:spike7`, runs one uniquely named container, removes the container, image and temp fixture on exit, and removes only dangling images created by its build (it snapshots pre-existing dangling IDs and keeps unrelated ones). `KEEP_IMAGE=1` is only for iterating.
- During development, `podman images` showed the image at 2.47 GB and no leftover containers; `df -h /home` had 141 GB free before and after. The pre-existing dangling `archlinux` images (`ad77cf4a18d8`, `a3ccad9ea8dd`) were not touched.
- Scratch outside the repository: development logs remain in `/tmp/oc-launcher-run*.log`, `/tmp/build*.log`, `/tmp/labwc-*` (tiny; not in the worktree); the spike itself uses `mktemp -d` under the system temp dir and removes it.
