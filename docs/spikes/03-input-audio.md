# Spike 03: input and audio isolation per slot

Date: 2026-12-12 · Task: `odd/tasks/phase-0-spikes.md` T3 (S3, S6) · Scripts: `spikes/03-input-audio/`

Times in logs are UTC (host local time is UTC-3).

## Result (machine stage)

- **Audio works and stays in the slot.** WirePlumber now runs under supervision and was alive after 2 min 14 s with 0 restarts. During a stream, Sunshine created its sinks in the slot's private PipeWire, and the Moonlight client received audio packets. The host PipeWire node list stayed byte-identical. Not tested yet: that a person hears the right audio on the right device.
- **Keyboard and mouse never create a host device.** The slot gets no `/dev/uinput`, so Sunshine (libvirtualhid) falls back to **XTest** on the slot's own Xwayland (`DISPLAY=:0`). Keys typed in a Moonlight client reached an X11 window in the slot, and nothing appeared in the host `/dev/input` or in Hyprland.
- **Gamepads reach only their own slot.** They must be kernel devices (`/dev/uhid`), which are always host-wide. Three rootless parts handle this:
  - `oc-devtag.so` tags each device with its slot.
  - An in-container broker bind-mounts only that slot's nodes into the slot.
  - The default type is `xone`, which has no touchpad.

  Steam in slot A hot-plugged the brokered pad (`Steam controller device opened for index 0`). Slot B and Hyprland did not see it.
- **Not yet airtight without root.** Today the host keeps these pads off the desktop only through pre-existing udev rules from another tool (podstage), and only for names starting with `Sunshine`. The desktop's Steam could still open them, because the owner is `nicolas`. PlayStation types (`ds4`, `ds5`) and any `/dev/uinput` device reach Hyprland. The fix is a ready-to-apply udev rule plus four system groups (root, **not applied**, see "Awaiting human").

## Setup

`spikes/03-input-audio/` builds `localhost/open-console-input:spike`, a thin layer `FROM localhost/open-console-steam:spike`. It uses a multi-stage build, so no compiler ends up in the image.

| File | Purpose |
| --- | --- |
| `Containerfile` | Adds `oc-input-probe`, `oc-devtag.so`, `oc-xkeylog`, the broker, and the new entrypoints. |
| `entrypoint.sh` | Copy of the T2 entrypoint with these changes: `pipewire`, `wireplumber` and `pipewire-pulse` are each supervised (restart loop, log in `~/.local/state/open-console/<daemon>.log`), and WirePlumber starts only after the `pipewire-0` socket exists. `STEAM=0` skips Steam. `gamepad = $SLOT_GAMEPAD`. `DISPLAY=:0` is set for Sunshine (XTest). An optional `LD_PRELOAD` and `SUNSHINE_LOG_LEVEL` are supported. |
| `root-entrypoint.sh` | `ldconfig` as in T2. With `OC_BROKER=1` it makes `/dev` shared, starts the broker, and runs the player session in a child mount namespace (slave) where the host `/dev` view is detached. It drops to uid 1000 with the slot's extra group `OC_SLOT_GID`. Since T6 it exits non-zero if the host `/dev` view cannot be detached, and the drop clears the bounding set and sets no_new_privs. |
| `input-broker.sh` | Runs as root inside the user namespace. Every 0.25 s it looks for event and hidraw nodes whose `phys` or `HID_PHYS` ends in `@<slot>`, bind-mounts them at the same path in the slot's `/dev`, and unmounts them as soon as the path no longer belongs to a device tagged for this slot (gone, or its number reused by another device). |
| `probe/oc-devtag.c` | `LD_PRELOAD` for Sunshine. It appends `@$OC_SLOT_TAG` to the phys of every uinput device (`UI_SET_PHYS` / `UI_DEV_CREATE`) and uhid device (`UHID_CREATE2`). Names and ids are untouched. |
| `probe/oc-input-probe.c` | Creates one virtual pad, keyboard, mouse, touch or uhid pad, holds it, then destroys it. It sends no key or pointer events. |
| `probe/oc-xkeylog.c` | An X11 window that prints the key, button and motion events it receives. |
| `client/` | Throwaway image `localhost/open-console-moonlight-probe:spike` with `moonlight-qt` 6.2.0 in a headless labwc. It runs in the probe slot's network namespace. Paired only with probe slot p. |
| `run.sh` | Same commands as T2 (same HOMEs, same `:O` overlay over the real steamapps, same lib32 binds, same ports), plus `audio`, `vinput`, `audit`, `probe`, `client`, `client-up`, `client-stream`, `client-down`, and probe slots `p` (49189) and `q` (49289), which have their own HOMEs, no Steam and no library. |
| `gamepad-matrix.sh` | Loops over Sunshine gamepad types with the probe client and writes host snapshots to `spikes/.state/input-probe/matrix.txt`. |
| `host/72-open-console-slot-input.rules` | Host udev rule (needs root). The T3 version was installed by the user (see "Result with the human"). The T6 revision adds a catch-all for unknown slot tags; the user installed it (byte-identical to the repo copy, checked with `cmp`). |

Input modes (`run.sh` env): `INPUT=uhid` (default) passes `--device /dev/uhid` only. `INPUT=all` adds `/dev/uinput`, and is for tests only. `INPUT=none` is the T2 behaviour. `DEVTAG=1` and `BROKER=1` are the defaults. The broker adds `--cap-add SYS_ADMIN` (this user namespace only) and `-v /dev:/run/oc-host-dev:ro`. `SLOT_GAMEPAD` defaults to `xone`. Per-slot groups: a=2001, b=2002, p=2003, q=2004 (container gids).

## Evidence (observed)

### Audio

| Check | Observed |
| --- | --- |
| WirePlumber alive after 2 min | probe slot p streaming: `ps -o pid,etime,args`: `pipewire 02:15`, `wireplumber 02:14`, `pipewire-pulse 02:14`. `grep -c exited` in the three daemon logs: `0 / 0 / 0` |
| Sunshine audio | `Setting default sink to: [sink-sunshine-stereo]`, `Found default monitor by name: sink-sunshine-stereo.monitor`, `Opus initialized: 48 kHz, 2 channels, 96 kbps (total), LOWDELAY` |
| Inside the slot (`./run.sh audio p`) | `Server Name: PulseAudio (on PipeWire 1.6.12)`, `Default Sink: sink-sunshine-stereo`. Sinks: `sink-sunshine-stereo` (IDLE), `-surround51`, `-surround71`, plus their `.monitor` sources. pw-cli nodes: `Dummy-Driver`, `Freewheel-Driver`, the three sinks, `sunshine` (`Stream/Input/Audio`) |
| Client side | moonlight-qt: `Received first audio packet after 500 ms` (the client container has no sound card, so nothing played) |
| Host untouched | `pw-cli ls Node \| grep node.name \| sort` before and during the stream: `diff` empty, 8 nodes. `pactl list short sinks` on the host: only `alsa_output.*hdmi-stereo`, `alsa_output.*iec958-stereo`, `bluez_output.*` |
| T1/T2 "WirePlumber not running" | Not reproduced. The exact T2 sequence (`pipewire & sleep 0.5; wireplumber & pipewire-pulse &`) in a bare container kept `wireplumber` alive for `02:10`. The only log lines are notices about the missing system bus. The cause in T1/T2 is unknown. T3 keeps the fix: supervision, waiting for the socket, and per-daemon logs, so an exit is visible and recovered |

### Sunshine's input stack (v2026.914.233613)

- Sunshine uses **libvirtualhid**, Linux backend `linux-uhid-uinput` (strings in `/usr/bin/sunshine`):
  - Gamepads: `xone`, `switch`, `ds4` and `ds5` use **`/dev/uhid`** (kernel HID drivers create the evdev and hidraw nodes). `x360` and `generic` use **`/dev/uinput`** (`create libvirtualhid gamepad: failed to open uinput device` without it).
  - Keyboard, mouse, touchscreen and pen use **`/dev/uinput`**. Without it they fall back to **XTest** (`XTestKeyboard`, `XTestMouse`, `failed to open X display for XTest keyboard fallback`).
- Without `/dev/uhid` (T2): `Gamepad x360 is disabled due to gamepads.virtualhid-not-available` … `No gamepad input is available`. With `/dev/uhid` these warnings are gone.
- `GET /api/virtual-input/status` (`./run.sh vinput p`) reports Windows drivers only; Linux needs no driver or license:
  `{"vigembus":{"error":"ViGEmBus is only available on Windows","installed":false,...},"virtualhid":{"backend_name":"","error":"libvirtualhid driver status is only available on Windows","installed":false,"requires_installed_driver":false,...}}`.
  `/api/virtual-input/license` was not called. Its strings say `License management is not available on this platform`; the paid "Virtual HID Driver" is a Windows product.

### Where devices appear

Method: the probe Moonlight client (with one virtual Xbox 360 pad of its own) streamed from probe slot p, then `./run.sh audit` read the host sysfs, `udevadm info` and `hyprctl devices -j`. Every device below exists **only in the host `/dev/input`**. The slot's own `/dev` has no `input/` at all unless the broker adds nodes. Pre-existing host rules (`/etc/udev/rules.d/71-podstage-input-owner.rules` and `99-podstage-virtual-inputs.rules`, from another tool) set `ID_SEAT=seat9`, `OWNER=nicolas` and `MODE=0600` for names matching `Sunshine*` or `*passthrough*`.

| Sunshine device (type) | Kernel path | Host name / phys | Host node, seat | Hyprland |
| --- | --- | --- | --- | --- |
| gamepad `xone` | uhid, driver `microsoft` | `Sunshine (libvirtualhid) X-Box One Controller` / `libvirtualhid/uhid/045e:0b20/3@oc-probe-p`; `HID_UNIQ=045e:0b20/sunshine-gamepad-0`; hidraw7 | `nicolas:input 600`, seat9 | not listed |
| gamepad `switch` | uhid, driver `nintendo` | `Sunshine (libvirtualhid) Nintendo Pro Controller` + `… (IMU)` / `…/057e:2009/3@oc-probe-p` | `nicolas:input 600`, seat9 | not listed |
| gamepad `ds5` | uhid, driver `playstation` | `Wireless Controller`, `… Motion Sensors`, `… Touchpad` / evdev phys **empty**, bus bluetooth 054c:0ce6, uniq `02:00:f4:69:f8:84` | `root:input 660`, **seat0** | **`mice \| wireless-controller-touchpad`** |
| gamepad `ds4` | uhid, driver `playstation` | `Wireless Controller` (+ Motion Sensors, Touchpad) / evdev phys empty, `HID_PHYS=libvirtualhid/uhid/054c:05c4/3@oc-probe-p` | `root:input 660`, **seat0** | **`mice \| wireless-controller-touchpad`** |
| gamepad `x360` | uinput (needs `INPUT=all`) | `Sunshine (libvirtualhid) X-Box 360 Controller` / `oc@oc-probe-p` | `nicolas:input 600`, seat9 | not listed |
| gamepad `generic` | uinput | not created with `INPUT=uhid` (`failed to open uinput device`) | – | – |
| keyboard (`INPUT=all`) | uinput | `libvirtualhid Keyboard` / `oc@oc-probe-p` | `root:input 660`, **seat0** | **`keyboards \| libvirtualhid-keyboard`**, `mice \| libvirtualhid-keyboard-1` |
| mouse (`INPUT=all`) | uinput | `libvirtualhid Mouse`, `libvirtualhid Mouse (Absolute)` | `root:input 660`, **seat0** | **`mice \| libvirtualhid-mouse`, `libvirtualhid-mouse-(absolute)`** |
| touch / pen (`INPUT=all`) | uinput | `libvirtualhid Touchscreen`, `libvirtualhid Pen Tablet` | `root:input 660`, **seat0** | **`touch \| libvirtualhid-touchscreen`, `tablets \| libvirtualhid-pen-tablet`** |
| keyboard and mouse (`INPUT=uhid`) | **XTest** into the slot's Xwayland | no kernel device | – | – |

With `INPUT=all`, Sunshine creates all five keyboard, mouse, touch and pen devices at **session start**, before any key is pressed. Their names do not start with `Sunshine`, so on this host they land on seat0, and Hyprland would take the client's typing and pointer.

Probe devices created with `oc-input-probe` agree with the table. `oc-probe gamepad` (no rule match) was on seat0 as `root:input 660`, and Hyprland ignored it (joystick only). Names starting with `Sunshine (libvirtualhid)` (pad, keyboard, mouse, touch) went to seat9 and Hyprland ignored them. A plain `libvirtualhid Keyboard` went to seat0 and Hyprland listed it as `keyboards | libvirtualhid-keyboard`.

### XTest keyboard and mouse stay in the slot

`INPUT=uhid`, with `oc-xkeylog` running as an X11 window on the slot's `:0`. `wtype -s 200 "hello"` went into the Moonlight client window. The slot's window printed `FocusIn`, `Motion 958,512`, then `KeyPress keysym=h` … `KeyRelease keysym=o` (all five letters). Host audit during the test showed no keyboard or mouse device, and Hyprland had no new entry.

### Broker: each slot sees only its own pad

| Check | Observed |
| --- | --- |
| Session view (`podman exec` joins PID 1's namespace) | `/run/oc-host-dev` is empty (detached). Sunshine and PID 1 share `mnt:[4026532998]`. The broker is in the parent namespace |
| Own pad (probe slot p, xone from the client) | `[broker] + /dev/input/event21 (13:85)`, `[broker] + /dev/hidraw7 (243:7)`. In the slot: `crw------- player event21`, `crw------- player hidraw7`; `open /dev/input/event21 ok` |
| Input flows | After the client window got focus: `timeout 5 cat /dev/input/event21` in the slot → `360 bytes of evdev events`; `cat /dev/hidraw7` → `68 bytes of HID reports` |
| Foreign pad (the client's own pad, `Sunshine probe client pad`, seat9, owner `nicolas`) | not in the slot: `/dev/input/event20: No such file or directory` |
| Two slots (p and q) | A uhid pad tagged `@oc-probe-q` was created while p had its own. **p sees** `/dev/hidraw7 /dev/input/event21`; **q sees** `/dev/hidraw8 /dev/input/event22`. When q's pad was destroyed: `[broker] - /dev/hidraw8`, `[broker] - /dev/input/event22` |
| Host keyboard from a slot | Without the broker's detach, a player process got `Permission denied` on `/run/oc-host-dev/input/event6` (keyboard). The host mouse `event2` has an ACL `user:nicolas:rw`, which is why the detach is needed |
| Steam in slot A (real HOME) | A probe pad tagged `@oc-steam-a` (`--id 045e:028e`) was hot-plugged into A's `/dev/input/event20` by the broker. A's `controller.txt`: `Product: Xbox 360 Controller`, `!! Steam controller device opened for index 0.`; on removal: `Controller 0 disconnected` |
| Steam in slot B at the same time | B's `/dev/input` was empty; B's `controller.txt` had 0 new `device opened`/`Product` lines |
| Hyprland during all broker tests | no `x-box`/`libvirtualhid` entry (`grep -c` → 0) |
| Per-slot group | Sunshine of p on the host: `Groups: 1000 100983 100992 100995 102002` (container gid 2003 → host 102002) |

### Disk

`/home` had 20 GB free at the start and 15 GB at the end. Of that, 4.3 GB is a Steam copy-up in slot B (see below). The images are `open-console-input` (a thin layer over the steam image) and `open-console-moonlight-probe` (1.65 GB). The rebuilds also left dangling builder and intermediate images.

## Safety log: virtual devices the desktop saw

No key, pointer or touch event was ever sent to these devices (the client pad never pressed anything during these runs, and the client had no touchpad). Each device was removed by stopping the slot or the probe.

| When (UTC) | Device | Host consumer | Removed after |
| --- | --- | --- | --- |
| 22:00:16 | `Wireless Controller Touchpad` (Sunshine `ds5`, uhid) | Hyprland, as mouse `wireless-controller-touchpad` | about 2 min (session kept alive after the client left; the slot was stopped) |
| ~22:08 | `Wireless Controller Touchpad` (Sunshine `ds4`) | Hyprland, as mouse | about 3 s |
| ~22:08:50 | `libvirtualhid Keyboard`, `Mouse`, `Mouse (Absolute)`, `Touchscreen`, `Pen Tablet` (`INPUT=all`) | Hyprland: keyboards, mice, touch, tablets | about 3 s |
| ~21:55 | probe `libvirtualhid Keyboard` (oc-input-probe, silent) | Hyprland, keyboard `libvirtualhid-keyboard` | 6 s |

At the end, the audit shows only the pre-existing `ydotoold virtual device` (not ours) and the physical devices. Hyprland lists only the Logitech, Kingston and power buttons plus `ydotoold`. No host Steam ran at any time.

## Problems found and fixes

1. **Sunshine's PS pads and every uinput device bypass name-based rules.** `ds4`/`ds5` are named `Wireless Controller` with an empty evdev phys, and the uinput keyboard and mouse are `libvirtualhid …`. Fix: the slot never gets `/dev/uinput` (keyboard and mouse use XTest), the default pad is `xone`, and devices are matched by a per-slot tag instead of by name.
2. **All slots' devices look identical.** Every slot uses the same names, `HID_UNIQ` `…/sunshine-gamepad-0`, and phys `libvirtualhid/uhid/<vid:pid>/<n>`. Fix: the `oc-devtag.so` preload appends `@<slot>` to phys or `HID_PHYS`. Observed: `[oc-devtag] uhid CREATE phys=libvirtualhid/uhid/045e:0b20/3@oc-probe-p`. `hid-playstation` does not copy phys to its evdev children, so rules must read `HID_PHYS` from the HID parent.
3. **Kernel devices never appear in the container.** Rootless containers cannot `mknod`, and the nodes are created after the container starts. Fix: the broker, which uses bind mounts by a namespaced root with `CAP_SYS_ADMIN`. Steam found the hot-plugged node without udev in the container.
4. **Stale binds.** The kernel reuses event and hidraw numbers, and a reused number has the same `major:minor` (`event21` is always `13:85`). A bind of a removed device's node therefore opens whatever device gets that number next, which may belong to another slot. The bound inode keeps the old owner and group, so the host udev rule does not stop this. Comparing `major:minor` cannot detect a reuse. The real guard is the tag check: every pass re-reads phys or `HID_PHYS` and unbinds any path that is no longer this slot's. Residual window: up to one poll interval (0.25 s) plus the pass itself. A file opened through the stale node in that window stays open after the unbind, because removing a bind does not revoke open fds. Phase 1 needs an event-driven broker (udev or netlink monitor) and a revoke (`EVIOCREVOKE` on evdev) to close it.
5. **Pairing API.** `POST /api/pin` needs `pairing_id` from `GET /api/pin` (`pairing_id must contain exactly 32 hexadecimal characters`), as in T4.
6. **`--rm` removal is asynchronous.** An immediate `up` after `down` failed with "name already in use". `down` and `client-down` now wait.
7. **Moonlight-qt forwards gamepad input only when its window is focused.** After one `wtype` key, events flowed. This matters for the probe client only.
8. **Steam updates by itself again (L15).** Slot B's Steam ran for about 1 min for the cross-slot check. It committed a Valheim update (`965 updated, 17 moved, 35 deleted files`) and `SteamLinuxRuntime_soldier` (`1327 updated`) into B's overlay upper: **4.3 GB** in `spikes/.state/steam-b/upper/common`. Slot A's upper is 120 KB. Not deleted: that is the parent's or the user's call. The real library is the lower layer and was not written.

## Alternatives considered

| Approach | Root? | Isolation | Trade-offs |
| --- | --- | --- | --- |
| **XTest for keyboard and mouse (chosen)** | no | complete: no kernel device | Only X11 clients see input. That covers Steam and Proton/X11 games on labwc's Xwayland, but not native Wayland apps in the slot. No raw relative mouse (games using evdev/raw input see none). Touch and pen are unavailable (Moonlight then sends mouse; to confirm with the phone) |
| **uhid gamepads + devtag + broker (chosen)** | no | per slot, inside containers | Needs `--cap-add SYS_ADMIN` (namespaced) and `-v /dev:…:ro` (visible only to the broker). Polling with a 0.25 s race. The host still sees the devices: keeping them off Hyprland and away from the desktop's Steam needs the udev rule below (today partly done by the podstage rules) |
| **udev rule on the per-slot tag + per-slot group (proposed)** | yes, once | host-wide: `LIBINPUT_IGNORE_DEVICE=1`, not seat0, no uaccess. Only the slot's subgid can open (not `nicolas`, so not the desktop's Steam, and not the other slot) | Group names must exist (`groupadd -g 102000 …`). gids follow `/etc/subgid` and `keep-id`. A product daemon would generate this (one root setup step) |
| udev by name (podstage style, `Sunshine*` → seat9) | yes | partial | Misses `Wireless Controller` and `libvirtualhid Keyboard/Mouse/…` (observed). Owner `nicolas`, so the desktop's Steam and both slots can open every pad |
| Hyprland `device[<name>]:enabled=false` | no (user config) | Hyprland only | Names are the same for every slot and change per type. Does not stop the desktop's Steam or other slots. Another compositor would need its own config |
| Give the slot `/dev/uinput` | no | none | Keyboard, mouse, touch and pen land on seat0 and Hyprland takes them (observed) |
| Bind the whole host `/dev/input` into the slot | no | none | The slot sees every slot's pads and the host mouse (ACL for `nicolas`) |
| Separate host uid per slot (no `keep-id`, `OWNER=<subuid>`) | yes | strongest | HOME ownership changes (`podman unshare chown`). `/dev/uhid` needs an ACL per slot uid. Larger change than the per-slot group, same effect for devices |
| Input proxy (CUSE `/dev/uinput` or a Wayland virtual-pointer/keyboard bridge) | no or yes | complete | Custom code per protocol. Gamepads still need a kernel device for Steam/SDL. Deferred |

## Risks and open points

- **The desktop's Steam.** Until the rule is installed, slot pads are `nicolas`-owned (podstage rule), so a desktop Steam running during a stream would see them as extra controllers. Keep the desktop Steam closed for the human test.
- **The current working state depends on the podstage rules.** Without them, Sunshine pads would be `root:input 0660`, the slot could not open them, and the `xone`/`switch` pads would be seat0. They would stay off Hyprland (libinput ignores pure joysticks), but `switch` has an IMU device.
- **Not verified by machine.** Steam reacting to button presses of a Sunshine `xone` pad (Steam detection was shown with a uinput X360 probe). Moonlight's touch-to-mouse without uinput. The phone's on-screen keyboard through XTest in Steam's CEF UI. Hearing the audio.
- `oc-devtag.so` is a hook on `write`/`ioctl` of a closed-source-ish binary. A Sunshine update that writes uhid events with `writev` or creates devices another way would bypass the tag: the broker would then expose nothing (fails closed), and the rule would not match (fails open to seat0 for PS types).
- Scratch: probe-only state in `spikes/.state/input-probe`, `input-probe-q` and `moonlight-probe` (a few MB; the probe client is paired only with probe slot p).

## Awaiting human

Commands are run from `spikes/03-input-audio/`. Keep the **desktop Steam closed** during the test.

1. **Optional but recommended (root): install the isolation rule.** It is not required for the test to work on this PC, because the podstage rules already give the pads to `nicolas`. Without it, step 6's "desktop Steam does not react" cannot pass.
   ```sh
   sudo groupadd -r -g 102000 oc-slot-a
   sudo groupadd -r -g 102001 oc-slot-b
   sudo groupadd -r -g 102002 oc-probe-p
   sudo groupadd -r -g 102003 oc-probe-q
   sudo install -m 644 host/72-open-console-slot-input.rules /etc/udev/rules.d/
   sudo udevadm control --reload
   ```
   Undo:
   ```sh
   sudo rm /etc/udev/rules.d/72-open-console-slot-input.rules && sudo udevadm control --reload
   sudo groupdel oc-slot-a; sudo groupdel oc-slot-b; sudo groupdel oc-probe-p; sudo groupdel oc-probe-q
   ```
2. **Decide on B's 4.3 GB copy-up** (`spikes/.state/steam-b/upper`): delete it before the test or keep it. Steam may grow it again while B runs; watch with `du -sh ../.state/steam-*/upper`.
3. **Start both slots:** `./run.sh up a` and `./run.sh up b` (defaults: `INPUT=uhid`, broker, devtag, `SLOT_GAMEPAD=xone`). Check `./run.sh status` and `./run.sh audit`.
4. **Connect phone-1 to slot A** (`<host-lan-ip>:48989`, already paired) and **device-b to slot B** (`<host-lan-ip>:49089`). Stream "Open Console".
5. **On each device, use the on-screen gamepad**, then the **on-screen keyboard**, then touch as a mouse. Check each of the following:
   - Slot A's Steam reacts only to phone-1, and slot B's only to device-b.
   - `./run.sh audit` shows `Sunshine (libvirtualhid) X-Box One Controller … @oc-steam-a` and `… @oc-steam-b`, and the **hyprctl section has no new entry**.
   - The desktop pointer and keyboard focus do not move.
   - Each slot's `/dev/input` holds only its own pad: `podman exec oc-steam-a ls /dev/input` and the same for `oc-steam-b`.
   - With the rule installed, the pads show `root:oc-slot-a 660` / `root:oc-slot-b 660` and `LIBINPUT_IGNORE_DEVICE=1`.
6. **Answer a Steam dialog from Moonlight** (for example open a game page and back out without pressing Play). Optional, with the rule installed: open the desktop Steam and confirm it does not list a slot pad, then close it.
7. **Audio:** make sound in each slot, for example Steam Big Picture's navigation sounds while moving with the gamepad, or a game trailer on a store page. The image has no sample sound file. Confirm that each device hears only its own slot and the PC speakers stay silent.
8. **Stop:** `./run.sh down a; ./run.sh down b`. Report back: the agent then records `audit`, the broker logs (`podman logs oc-steam-a | grep broker`) and the upper sizes.

## Result with the human (2026-12-12)

Rule `72-open-console-slot-input.rules` and groups oc-slot-a (102000), oc-slot-b (102001), oc-probe-p, oc-probe-q installed by the user. Desktop Steam closed. phone-1 streamed slot A, device-b streamed slot B, at the same time.

User: "si ambos funcionan independientes, ambos se escuchan independientes, y ambos controles funcionan independientes".

Observed from the host during the test:

| Check | Observed |
| --- | --- |
| Slot A pad | `/dev/input/event21`, `Sunshine (libvirtualhid) X-Box One Controller`, `root:oc-slot-a 660`, `OC_SLOT=oc-steam-a`, `LIBINPUT_IGNORE_DEVICE=1`, `ID_SEAT=seat9` |
| Slot B pad | `/dev/input/event20`, same name, `root:oc-slot-b 660`, `OC_SLOT=oc-steam-b`, `LIBINPUT_IGNORE_DEVICE=1`, `ID_SEAT=seat9` |
| Per-slot view | `oc-steam-a: /dev/input = event21`; `oc-steam-b: /dev/input = event20` |
| Desktop | `hyprctl devices`: no virtual device |
| Host audio | 8 PipeWire nodes, none from Sunshine |

Notes:

- `ID_SEAT` ends as `seat9`, not the rule's `seat_opencon`: a later pre-existing rule (podstage) overrides it. Not seat0, so the desktop is unaffected; the product's own rule set should own seat assignment.
- Slot B's Steam again downloaded 4.3 GB of updates into its upper layer during the test (L15, L19). Deleted after the test.
- After stopping both slots: no Sunshine devices left in the host `/dev/input`.

## Review follow-up (T6)

Hardening after the independent phase-0 review (`odd/tasks/phase-0-spikes.md` L23, T6). Date: 2026-12-13 (UTC).

What changed:

| Area | Change |
| --- | --- |
| Privileges | Every slot `podman run` (T2 and T3 `up` and `login`, and the T3 `probe`) passes `--security-opt no-new-privileges`. Both `root-entrypoint.sh` drop with `setpriv --reuid=1000 --regid=1000 <groups> --inh-caps=-all --bounding-set=-all --no-new-privs`. `ldconfig`, `mount --make-shared /dev`, `unshare --mount` and the broker run before the drop and still work under no-new-privileges. Only the broker (root of the user namespace) keeps `CAP_SYS_ADMIN`. |
| Fail closed | In the player's child mount namespace, if `umount -l /run/oc-host-dev` fails, or `/run/oc-host-dev/input` is still visible afterwards, the container exits 1 before any player process starts. |
| `oc-devtag.c` | The shim no longer truncates. If the original phys plus `@<slot>` does not fit (64-byte uhid phys field, 128-byte uinput buffer), the create fails with `ENAMETOOLONG` and the log shows `[oc-devtag] REFUSED …`. A failed default `UI_SET_PHYS` before `UI_DEV_CREATE` also refuses the create. The uhid phys is read with `strnlen(…, 64)`, so the field may lack a NUL. Writes longer than `struct uhid_event` are still tagged. Per-fd state is cleared on `close`, `close_range` and `dup2`/`dup3`. |
| Udev rule | A catch-all for uhid devices whose `HID_PHYS` is `*@oc-*` with no known slot (input and hidraw) sets `root:root 0600`, `LIBINPUT_IGNORE_DEVICE=1`, `ID_SEAT=seat_opencon` and `TAG-="uaccess"`. The uinput `phys` catch-all gets the same seat and uaccess handling. The header now describes the installed state. |
| Broker | Entries with an empty `dev` file are skipped. The stale-bind rationale is corrected (Problems, item 4). |
| `run.sh` | The subgid comment is corrected: container gid maps to host `99999 + SGID` (observed 2001 → 102000). The usage text lists slot `q`. |

Observed checks (probe slot p, no client, `STEAM=0`):

- `podman inspect oc-probe-p`: `SecurityOpt [no-new-privileges]`.
- Player processes (`sunshine` as PID 1, the entrypoint, `pipewire`, `wireplumber`, `pipewire-pulse`, `labwc`): `Uid 1000`, `CapPrm/CapEff/CapInh/CapAmb 0`, `CapBnd: 0000000000000000`, `NoNewPrivs: 1`. Broker: `Uid 0`, `CapBnd 00000000802405fb`, `NoNewPrivs: 1`, in a separate mount namespace.
- Player namespace: no `oc-host-dev` mount in `/proc/self/mountinfo`, and `/run/oc-host-dev` is empty. The broker's namespace still has the devtmpfs at `/run/oc-host-dev`.
- Sunshine: `Found H.264 encoder: h264_nvenc`, `Found HEVC encoder: hevc_nvenc`, `Found AV1 encoder: av1_nvenc`. `Failed to gain CAP_SYS_ADMIN` is the T1 message (KMS only, unused).
- Forced failure: a fake `umount` that exits 32 gives `[slot] cannot detach the host /dev view …; refusing to start the player session`, container exit 1. A fake `umount` that exits 0 without unmounting gives `[slot] host /dev view still visible after umount; …`, exit 1.

The user installed this revision (root); `cmp` against the repo copy is silent. Command used:

```sh
sudo install -m 644 spikes/03-input-audio/host/72-open-console-slot-input.rules /etc/udev/rules.d/72-open-console-slot-input.rules && sudo udevadm control --reload
```

The T2 image (`localhost/open-console-steam:spike`) still contains the old T2 `root-entrypoint.sh` until it is rebuilt (`spikes/02-steam-sandboxes/run.sh build`). The T3 image overrides that file and was rebuilt.

Known remaining gap, not fixed here: **isolation is not solved against a hostile slot.** The tag comes only from the `LD_PRELOAD` on Sunshine. Any process in a slot can open the slot's `/dev/uhid` and create an UNTAGGED device, which udev treats like any other HID device and the host desktop may use. It can also create a FORGED device tagged as another slot (for example `…@oc-steam-b`), which that slot's broker then exposes and udev gives to that slot's group. The isolation shown in T3 holds only for a cooperative Sunshine. This is a phase-1 design item: the host side, not the slot, must decide which slot a device belongs to (for example a host-side device creator, or a per-slot uhid proxy). The stale-bind window of the broker (Problems, item 4) is also open.
