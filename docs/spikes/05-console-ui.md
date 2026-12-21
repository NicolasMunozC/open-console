# Spike 05: the console launcher (Tauri 2) inside a slot

Date: 2026-12-13 (UTC) · Task: `odd/tasks/phase-1-remote-session.md` T2 (S4, S9) · Scripts: `spikes/05-console-ui/`

Times in logs are UTC. Probe slot `q` (`oc-probe-q`, base port 49289, group `oc-probe-q`), no Steam, no library.

## Result

| Point | Status | Short evidence |
| --- | --- | --- |
| 1. Tauri 2 app builds for this host and runs fullscreen in the slot's headless labwc | **met** | Tauri 2.13.1 / wry 0.58.2 / WebKitGTK 2.54.4. A grim screenshot inside the slot shows the 1920×1080 page. Works on **Wayland** with no WebKit variables. Also works on **Xwayland** (`GDK_BACKEND=x11`), but only with `WEBKIT_DISABLE_DMABUF_RENDERER=1`. |
| 2. Sunshine in that slot captures it with NVENC | **met, real stream** | Sunshine: wlr capture of `HEADLESS-1` 1920x1080, `Found H.264/HEVC/AV1 encoder: *_nvenc`. A real Moonlight stream from a phone to slot q worked and showed the launcher fullscreen, see "Human check (done)". |
| 3. Gamepad API sees the slot's uhid pad and a button press | **met with two conditions; fallback proven with a real Moonlight pad** | `gamepadconnected 0 Sunshine (libvirtualhid) X-Box One Controller mapping=standard`, then `api #0 button 0 down`. This needs (a) a udev database entry for the node and (b) the pad to exist and the window to be active **before** the page starts. A pad hot-plugged later is never seen. The fallback (Rust reads evdev and emits Tauri events) saw every pad, hot-plugged or not, in every run. |
| 4. Measurements | **met** | Image +304 MB. Binary 7.0 MB. Process start → first frame 430–665 ms on Wayland, 233–319 ms on X11. PSS about 295 MB (RSS about 500 MB). |

**Recommendation for T6:** use the Rust evdev reader as the launcher's gamepad input, and pass navigation to the page as Tauri events. Do not rely on WebKitGTK's Gamepad API. In a slot, a pad appears when the Moonlight client connects, so usually after the launcher has started. libmanette needs udev, which the slot does not have, so it can never see that pad (details below).

## Setup

| File | Purpose |
| --- | --- |
| `Containerfile` | It has three stages. `ui-base` = `localhost/open-console-input:spike` + `pacman -Sy webkit2gtk-4.1` (its layer is 297 MB). `builder` = ui-base + `rust gcc pkgconf`, so it links against the exact same libraries. The final stage = ui-base + the app binary + `oc-pad` (via `--build-context bin=`). The final image has no compiler. The T3 player entrypoint is kept as `steam-slot-entrypoint-t3`. |
| `console-ui-session.sh` | Replaces the player entrypoint. It waits for `wayland-0`, starts `open-console-ui` in a restart loop, logs to `~/.local/state/open-console/console-ui.log`, then `exec`s the unchanged T3 entrypoint (PipeWire, labwc, Sunshine). `UI_BACKEND=wayland\|x11`. `WEBKIT_*`/`GDK_*` variables pass through. |
| `src-tauri/` | Tauri 2 app. There is no tauri-cli: `cargo build --release` with the `custom-protocol` feature enabled by default (embeds `ui/`). It is its own `[workspace]`, so it is not part of the repo workspace. Commands: `ui_log` (the page reports to stdout), `evdev_pads`. A thread polls `/dev/input` every 500 ms, opens nodes that have gamepad buttons (0x120–0x13f) with the `evdev` 0.12 crate, and emits `pad` events (connected/button/axis/disconnected). |
| `ui/` | Plain HTML/JS, no toolchain. It shows a 4×3 game grid (S4 placeholder) with focus moved by keys, the Gamepad API or evdev events. It has two panels: "Gamepad API (WebKitGTK)" and "evdev (Rust fallback)". Every event is also logged through `ui_log`, so checks can run by machine. |
| `probe/oc-pad.c` | A uhid gamepad (16 buttons, hat, 4 axes) that **presses**: button 1, X right, hat down, `--presses` times. `--phys …@oc-probe-q` makes the broker bind it into the slot, and the host rule then gives it to `oc-probe-q`. `--id/--ver/--name` let it imitate Sunshine's xone pad (`045e:0b20`). |
| `run.sh` | `build`, `up` (same slot shape as `spikes/03 up q`: uhid, devtag, broker, gid 2004, `STEAM=0`, its own HOME `spikes/.state/console-ui/home`), `down`, `logs`, `uilog`, `status`, `shot`, `pad`, `restart-ui`, `udevdb`, `focus`, `stats`. |

Build: `./run.sh build`. Cargo runs in the builder container with `CARGO_HOME`/`CARGO_TARGET_DIR` in `spikes/.state/console-ui/cargo` (1.3 GB). The first build took `real 3m4s` (`Finished release in 2m 24s`). Rebuilds use the cache.

## Evidence (observed)

### 1. The app in the slot

| Check | Observed |
| --- | --- |
| Build | `Compiling wry v0.58.2`, `Compiling tauri v2.13.1`, `Finished release`. The image build checks `! ldd … \| grep 'not found'` for libwebkit2gtk and the app. |
| Process tree | `./run.sh status`: `sunshine` (PID 1), `labwc`, `open-console-ui`, `WebKitNetworkProcess`, `WebKitWebProcess` |
| Wayland start | `[ui-wrap] exec … backend=wayland groups=1000 983 992 995 2004`, `start … GDK_BACKEND=Some("wayland")`, `ui: loaded isSecureContext=true getGamepads=true`, `ui: first-frame` |
| Pixels | `./run.sh shot` → `spikes/.state/console-ui/home/slot-shot.png`: the full 1920×1080 grid, with no decorations and no gaps. `wlr-randr`: `HEADLESS-1 … 1920x1080 px (current)` |
| GPU | `/proc/<pid>/maps` of `open-console-ui` and `WebKitWebProcess` (Wayland): `libEGL_nvidia.so.620.85.02`, `libnvidia-egl-wayland`, `libnvidia-egl-gbm`, `/dev/nvidia0`. WebKit renders on the NVIDIA GPU with **no** `WEBKIT_DISABLE_*` variable. |
| Xwayland, default | `UI_BACKEND=x11`: `Failed to create GBM buffer of size 1920x1080: Invalid argument` (twice). The page loads (`ui: loaded`), but there is **no `first-frame`** and the screenshot is blank (`shot-x11.png`). |
| Xwayland + `WEBKIT_DISABLE_DMABUF_RENDERER=1` | `first-frame` at +319 ms, and the screenshot shows the grid (`shot-x11-nodmabuf.png`). The window is focused at once (`window main focused=true` at +181 ms). Whether it still renders on the GPU was not checked (no NVIDIA libs found in the maps of the newest WebProcess). |
| `WEBKIT_DISABLE_COMPOSITING_MODE` | never needed |

### 2. Sunshine capture with NVENC (slot q, launcher on screen)

```
[wayland] Found interface: zwlr_screencopy_manager_v1(30) version 3
[wayland] Resolution: 1920x1080   [wayland] Name: HEADLESS-1
Info: Screencasting with Wayland's protocol
Info: Found H.264 encoder: h264_nvenc [nvenc]
Info: Found HEVC encoder: hevc_nvenc [nvenc]
Info: Found AV1 encoder: av1_nvenc [nvenc]
```

`Failed to gain CAP_SYS_ADMIN` is the known T1 message (KMS only, not used). These are Sunshine's startup encoder probes against the live screencopy of the screen that shows the launcher. No client streamed from slot q, so no frame was encoded for a client.

### 3. Gamepads

Every pad is an `oc-pad` uhid device tagged `@oc-probe-q` and created inside slot q. Broker: `[broker] + /dev/input/event20 (13:84)`, `+ /dev/hidraw7`. Host view while a pad existed: `root:oc-probe-q 660`, `OC_SLOT=oc-probe-q`, `LIBINPUT_IGNORE_DEVICE=1`, `ID_SEAT=seat_opencon`. The `hyprctl devices -j` count of `open console|x-box|libvirtualhid` was `0`. The pads send only gamepad buttons and axes, never key or pointer events.

**Fallback (Rust evdev → Tauri events): works every time, including hotplug.**

```
evdev: connected /dev/input/event23 "Open Console test pad" 1209:0002      (pad created 35 s after the app)
ui: evdev connected /dev/input/event23 Open Console test pad
evdev: /dev/input/event23 key 0x130 = 1   →  ui: evdev /dev/input/event23 button 0x130 = 1
evdev: /dev/input/event23 key 0x130 = 0
evdev: disconnected /dev/input/event23 (No such device (os error 19))
```

**WebKitGTK Gamepad API.** The pad imitated Sunshine's xone (`--id 045e:0b20 --name "Sunshine (libvirtualhid) X-Box One Controller"`). Each row is a fresh app start (`restart-ui`), with the pad present before the start unless stated otherwise:

| Run | udev db entry | Window active before the page loaded | Node fds in the app | Gamepad API |
| --- | --- | --- | --- | --- |
| first runs | no | no (`hasFocus=false`) | 1 (evdev only) | `getGamepads count=0` |
| F2 | no | yes | 1 | nothing |
| F1 | yes | no; activated 1.1 s after start | **2** (libmanette opened it) | nothing |
| F3 | yes | yes | 2 | `gamepadconnected 0 Sunshine (libvirtualhid) X-Box One Controller mapping=standard`, `api #0 button 0 down` / `up`, `api #0 axis 0 = 1.00`, `getGamepads count=1` |
| hotplug | yes (written 1.5 s after the pad) | yes | – | nothing (the pad was created after the app started) |

With the X360 id (`045e:028e ver 0x110`, in libmanette's SDL database), the API also reported `button 13 down` for hat down. It worked the same under X11 (`UI_BACKEND=x11`).

Why (libmanette 0.2.13, the WebKitGTK gamepad backend):

1. **Discovery needs udev.** `strings libmanette-0.2.so.0` shows `g_udev_client_query_by_subsystem`, `ID_INPUT_JOYSTICK` and `udev_client_uevent_cb`. The only alternative is `/.flatpak-info` (a file monitor on `/dev/input`, used only inside Flatpak, where WebKit would also change its process model). The slot has no `/run/udev`: there is no udevd, so there is no device database and no `ID_INPUT_JOYSTICK`. F2 vs F3: with no entry, libmanette ignores the node.
2. **No hotplug.** The slot has its own network namespace (pasta) and no udevd. libudev's monitor gets no events, so a pad created after start is never added. The pad's removal is not reported to the page either.
3. **WebKit sends gamepad input only to an active window.** F1 vs F3: in this WebKit version, if the page starts while the window is inactive, the pad is never exposed, even after the window becomes active.
4. **labwc headless does not activate the first window** until some input exists. In a fresh slot: `hasFocus=false`, no `focused=true`. One virtual keyboard key (`./run.sh focus`, `wtype -k Shift_L`) gives `window main focused=true`. After that, new windows are active at once. On Xwayland the window is active at once.

The machine reproduction of F3 is `./run.sh up; ./run.sh focus; ./run.sh pad --id 045e:0b20 --wait 14 & ./run.sh udevdb; ./run.sh restart-ui`.

### 4. Measurements

| Metric | Observed |
| --- | --- |
| Image size | `open-console-input:spike` 2,410,552,771 B → `open-console-ui:spike` 2,714,417,871 B: **+303.9 MB**. Of that, `pacman -S webkit2gtk-4.1` is 297 MB (`Total Installed Size: 231.08 MiB`), the app binary 7 MB, and `oc-pad` 17 KB. The first build stored the binary twice (`RUN chmod` layer, +7 MB). Fixed with `COPY --chmod`. |
| App binary | `open-console-ui` **6,994,032 B** (release, `strip`, thin LTO, includes the embedded `ui/`) |
| Builder image | `open-console-ui-builder:spike` 4.78 GB (shares the 2.41 GB input layers; rust+gcc `Total Installed Size: 818.09 MiB`) |
| Start → first frame (Wayland, 12 starts) | wrapper exec → page `first-frame`: **506–741 ms**. Process start → first frame: **430–665 ms**. Typical about 530 / 470 ms. |
| Start → first frame (Xwayland, no dmabuf, 5 starts) | exec → first frame **285–370 ms**. Process → first frame **233–319 ms** |
| Container start → first frame | `podman run` at epoch 1797131384977 → `first-frame` at 1797131387554: **2.58 s**. This includes PipeWire, labwc and the wrapper's fixed 1 s wait. |
| Memory (Wayland, idle page) | RSS: `open-console-ui` 183–187 MB, `WebKitWebProcess` 241–263 MB, `WebKitNetworkProcess` 63 MB, **total about 500–513 MB**. PSS (`smaps_rollup`): 100 + 158 + 37 = **about 295 MB**. For comparison, Sunshine has an RSS of 316 MB and labwc 150 MB. |

"First frame" is the page's second `requestAnimationFrame` after `load`. Pixels were confirmed separately by screenshot, but the compositor's presentation time was not measured. These starts were warm (page cache filled by earlier runs). A truly cold start was not measured, because dropping caches needs root.

## Problems found

1. **Xwayland needs `WEBKIT_DISABLE_DMABUF_RENDERER=1`.** Otherwise it shows `Failed to create GBM buffer` and a blank window. On Wayland it is not needed.
2. **Gamepad API in a slot:** it needs a udev database and has no hotplug (see 3 above). The F3 conditions can be faked: the `udevdb` helper writes `/run/udev/data/c<maj:min>` as the slot root, and the app could be restarted after a pad appears. That is fragile, and a restart drops the UI state. The evdev fallback is the fix.
3. **The first window in headless labwc is not activated**, which blocks the Gamepad API and keyboard focus. Product options: send one virtual key at slot start, use a labwc rule that focuses new windows, or use Xwayland.
4. **Keyboard from Moonlight reaches only X11 clients** (spike 03: XTest on `:0`, no uinput). On Wayland the launcher would get no Moonlight keyboard or mouse (not tested with a client here, inferred from spike 03). If T6 wants keyboard/mouse fallback navigation, run the launcher on Xwayland with `WEBKIT_DISABLE_DMABUF_RENDERER=1`.
5. **Zombies.** When the app was killed, its WebKit children were reparented to PID 1 (Sunshine), which does not reap them: `ps` showed 6 `<defunct>` WebKit processes after a few restarts. The product slot needs a real init (`podman run --init` or a reaper in the entrypoint), and the launcher supervisor should stop the whole process group.
6. **Broker race (spike 03, item 4) seen from the app.** After a pad was removed, the poller sometimes found the broker's empty placeholder file: `cannot open /dev/input/event20: Permission denied`. It is harmless (the path is retried after it vanishes), but T6 should treat EACCES/ENODEV on a fresh node as "not ready". An event-driven broker would remove this.
7. `gtk_window_set_titlebar() called on a realized window` (GTK warning from wry with `decorations: false`): harmless.

## Recommendation for T6

- **Stack:** Tauri 2 (wry 0.58, WebKitGTK 4.1) with plain HTML/JS or Svelte. The page loads from the embedded `tauri://` protocol (`isSecureContext=true`). Build in a builder stage from the same base as the slot. A cached `CARGO_HOME`/target in `spikes/.state` (or the workspace `target/`) keeps rebuilds fast.
- **Gamepad input:** the Rust side owns it. Read the slot's `/dev/input/event*` with `evdev` (or `gilrs` with its evdev backend and no udev), hot-plug by watching `/dev/input` (inotify instead of the spike's 500 ms poll), and map to logical actions (up/down/left/right/accept/back/menu). Send them as Tauri events. The page never calls `navigator.getGamepads()`. This also lets the daemon hand pads over to the game (stop reading, or `EVIOCGRAB` only while the launcher is in front).
- **Display:** Wayland is the simplest for rendering (no flags). Xwayland plus `WEBKIT_DISABLE_DMABUF_RENDERER=1` if Moonlight keyboard and mouse must reach the launcher (they do not on Wayland). Decide in T6 together with the focus fix.
- **Budget per slot:** about 300 MB of image (shared by all slots), about 300 MB PSS, under 0.7 s to first frame.

## Cleanup and disk

- Containers: `oc-probe-q` stopped (`--rm`). `podman ps -a` showed none of ours at the end.
- Images: removed the three dangling `open-console-ui` images left by rebuilds (`0a9163e04e0d`, `5edf65d67f18`, `bc047afeff78`). Kept `localhost/open-console-ui:spike` (2.71 GB virtual, +304 MB unique) and `localhost/open-console-ui-builder:spike` (4.78 GB virtual) for T6. Remove them with `podman rmi localhost/open-console-ui:spike localhost/open-console-ui-builder:spike`. The four other dangling 2.41 GB images are not from this spike.
- `df -h /home`: 77 GB free at the start, **76 GB free** at the end.
- Scratch: `spikes/.state/console-ui/` (1.3 GB: `cargo/` cache, `out/` binaries, `home/` slot HOME with the Sunshine state and `console-ui.log`, `build*.log`, `pad*.log`, `shot-*.png`). It is gitignored.

## Human check (done)

Real Moonlight on a phone against slot `q` (base port 49289) with the Moonlight on-screen gamepad, run by Nicolas on 2026-12-13 (UTC). Steps used: `./run.sh up`; add the PC as `<host-lan-ip>:49289` in Moonlight on the phone and pair it; enter the PIN in the slot's web UI at `https://127.0.0.1:49290` (user `slot`, password `slot`); stream "Open Console" and press A and the D-pad.

| Point | Observed |
| --- | --- |
| Stream | Worked: Sunshine captured the launcher with NVENC and Moonlight on the phone showed the full-screen launcher grid. |
| Pads in the slot | The "evdev (Rust fallback)" panel showed `Sunshine (libvirtualhid) X-Box One Controller`, hot-plugged after the launcher started. A gave `button 0x130 = 1/0`; the D-pad moved the focused tile (`ABS_HAT0X/Y` 16/17). |
| Gamepad API panel | Stayed at `0 mandos`, as the spike predicted (no hotplug, needs udev db + active window). |
| What the pad really sends | Raw evdev capture in the slot as uid 1000, gid 2004 over two runs: ABS 0,1 (left stick), 2 (LT), 3,4 (right stick), 5 (RT), 16,17 (hat); KEY 304 A, 305 B, 307 X, 308 Y, 310 TL, 311 TR, 314 SELECT, 315 START. Every control arrives; the spike UI only maps hat + A, so sticks with a deadzone are T6 work. |
| Moonlight keyboard | Not tested. |

Findings from the run:

1. **Host firewall.** `ufw` on the host blocked the slot's port block from the LAN while Sunshine answered locally with HTTP 200; opening the block (49284–49310 TCP/UDP for the local subnet) fixed it. Already recorded as L8 / T8 (`oc-firewall`).
2. **`localhost` is IPv6 first, pasta is IPv4 only.** `https://localhost:49290` fails (localhost resolves to `::1`; the pasta forward listens on IPv4 only) while `https://127.0.0.1:49290` works. The desktop app must show `127.0.0.1:<base+1>` for the slot web UI, or slots must also listen on IPv6.
3. **No mDNS in the slot.** Sunshine logs `Failed to create client: Daemon not running` (no Avahi daemon reachable in the slot), so the host had to be added manually as `<lan-ip>:<base>`. mDNS per console is T8.
4. **Moonlight (Android) pairing quirk.** A first pairing attempt left Moonlight closing on tap. Fixed by force-stopping Moonlight, deleting the PC entry, restarting the slot and opening the slot's web UI PIN page **before** requesting the PIN.
