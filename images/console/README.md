# Open Console console image

Product image for one remote console slot (T5d1/T5e1, L16/L20/L22/L32). It
contains the in-slot session, the profile mount helper, the Steam library Play
view and the optional slot API mount; the `ocd` daemon outside the container
owns profile registration, reservations and container lifecycle.

Covered specs: **S3** (one isolated session; picking a profile builds its
mount/pid sandbox inside the same session without restarting Sunshine),
**S5** (the PC library is the source; profiles only write their own layer; Play
mode freezes game files), **S8** (desktop untouched; the PC Steam library is
only a read-only overlay lower, never written), **S12/S13** game state and
closing are source-neutral (`source` + `id`) with per-source recognition rules
next to the launch code. Update/consolidate is deferred to T5h.

## Build

From the repository root (the build context includes `crates/`, `launcher/`
and `images/console/`; `.containerignore` keeps `target/`, `node_modules`,
`spikes/.state` and `.git` out of the context):

```sh
podman build -t localhost/open-console:dev -f images/console/Containerfile .
```

The image uses the same pinned Sunshine `v2026.914.233613` as the spikes and
installs Steam with its 32-bit libraries, labwc, Xwayland, PipeWire/WirePlumber,
D-Bus, the input broker/devtag and the runtime WebKitGTK 4.1 package. The page
is built in its own stage with `npm ci` from the committed lockfile; the Tauri
2 launcher program (`launcher/shell`) is built in a stage on the same Arch
base with `cargo build --release --locked`, and the final image contains only
the runtime WebKitGTK package and the programs/scripts. The build grows the
image by about 300 MB (WebKitGTK runtime), as measured in the T6d task. It installs no GPU driver: 64-bit NVIDIA
userspace comes via CDI and 32-bit NVIDIA libraries are bind-mounted read-only
by `ocd`. `labwc` and `sunshine` file capabilities are stripped because
rootless containers cannot grant them.


## Launcher in the session (T6d)

`session.sh` starts, in the session's own mount/PID namespace as uid 1000
(sees `/run/oc-api`, never a profile HOME or console `root/` state):

- a held virtual keyboard device (`oc-vkbd-hold`, `zwp_virtual_keyboard_manager_v1`)
  so headless labwc advertises a keyboard seat and WebKitGTK gets keyboard
  focus; it also keeps the compositor pointer hidden (see "Pointer hiding"
  below); and
- the Tauri 2 launcher (`open-console-launcher`) built from `launcher/shell`
  and `launcher/page` (`app_id` `open-console-launcher`), rendering on Wayland
  with no `WEBKIT_*` flags (NVIDIA via CDI on the PC; pixman/software when
  `WLR_RENDERER=pixman` in tests). The launcher no longer forces a blank cursor
  itself: the session compositor owns pointer visibility. While a game opens
  its page keeps «Ver qué está pasando» focused by default; A and B are ignored
  during the first 2.5 s (so a held or repeated launching press never cancels),
  after which B or A on «Volver a los juegos» cancels the opening.

The session `labwc` loads only the image's root-owned read-only config
(`/usr/local/lib/oc-session/labwc`, mode 0555 with `rc.xml` 0444, installed from
`images/console/labwc/rc.xml`) with `labwc -C`; labwc merges XDG configs from
the session's or a profile's HOME only with `-m`, so they cannot add to or
replace it. The config keeps the launcher always on top (`ToggleAlwaysOnTop`
for `open-console-launcher`), preserves labwc's default keybinds
(`<default />`) and binds `F24` to `HideCursor` for the pointer feature.
Being seen and focus are separate (Z1/Z2): the launcher gives
way by hiding its window and comes back by showing it (front rule L90: seen
everywhere except a playing game with an eligible window, or the source shown
on request or because it needs an answer); whenever a source or game window
exists it keeps the seat focus even while the launcher is on top, the launcher
never activates itself over it and takes focus back at once if it got it by
being mapped, and with several windows focus goes to the newest eligible game
window, else the newest source window. The pad follows what is seen, never the
seat focus. Moonlight keyboard input goes to the focused window behind the
launcher while the launcher is seen (Wayland has one seat focus and Steam
needs it); the pad never reaches a window behind the launcher, and mouse
clicks land on the launcher surface that is on top. Each source declares its
own client windows as a small data table of exact `app_id` matches (one row
today: source `steam` -> `app_id` exactly `steam`; Steam games are
`steam_app_<id>`, Proton local games may be `steam_app_0` or anything else).
While a game of another source exists in the session (opening, playing, menu,
closing), a window that is the client of a different source is foreign: it is
never eligible, never shown (not by attention, resume, «Ver qué está pasando»
or launcher-restart adoption) and never gets the seat focus; with no other
window the focus stays with the launcher. The rule is evaluated whenever a
window is chosen, not only when it maps, so a late or changed `app_id` counts
and a foreign first window never blocks the game's own window from becoming
eligible. Every non-foreign window that appears while the game is playing is
eligible and the newest wins, for a local game as for a Steam game (so a
game's own launcher window gives way to the game window); a foreign window is
never added to that choice. Foreign windows are logged with reason
`foreign_source`. With no current game, or when the game's source is the
client's own source, behaviour is as before: a source window keeps the seat
focus behind the launcher (Steam needs it), and when the local game ends the
launcher returns seen. A source client lives only while its game lives (T11):
Steam is started cold when a Steam game opens and closed completely when it
ends, so a local game runs with no Steam process or window in the session.

Both are supervised with `oc-supervise.sh` (own process group, 0.3 s initial
backoff doubling to 5 s) and bounded logs (`logs/vkbd.log`, `logs/launcher.log`
under the console `session/` state). A launcher crash or crash loop never ends
labwc, Sunshine, the stream, the profile or a game; after a crash with a game
window present the launcher restarts hidden and the SELECT+START chord brings
it back. The launcher window is created hidden, then shown fullscreen only
when the window policy says so (it stays hidden after a restart while a game
window is in front). The screen follows ocd and the player's actions only,
never windows: a running game is `playing` (or `menu` when opened). One front
rule lives in the policy: the launcher owns the front and the pad on every
screen except `playing` with an eligible game window (one that appeared after
the game was known to run, or explicitly chosen through resume/see) and the
source shown by request or because it needs attention. A window that existed
before is never brought forward by itself, including when the first snapshot
after Launch already says running; Error, Menu and closing screens keep the
launcher in front from the moment the action is taken; a launcher restart
during a running game keeps the existing game window in front. When `playing`
keeps the launcher in front without an eligible window, the page shows the
waiting view for the running game (truthful copy, default focus on seeing an
existing source/game window, a visible «Abrir menú» option, SELECT+START also
opens the menu, and A/B never close or cancel the game). When an eligible
window appears it takes the front by itself. Resuming always shows the newest
window that is not the launcher's. The Tauri capability only allows the page to listen
to `launcher:state`/`launcher:input`; custom commands are `launcher_ready` and
`launcher_send`. Navigation, new windows, downloads, context menu and devtools
are disabled, `PermissionResponse::Deny` answers every permission request, the
CSP is strict (`default-src 'none'; script-src 'self'; ...; connect-src ipc:
http://ipc.localhost`) and the `oc-image:` scheme is answered only by the logic
image loader (unknown or malformed ids get 404, never a path). The launcher
exits cleanly on SIGTERM, releasing the pad (`EVIOCGRAB` fds closed).

### Pointer hiding (L96, S4/S12)

Labwc 0.20.3 has a `HideCursor` action but no idle option or IPC; its cursor
is visible by default and only pointer motion/stylus/gesture makes it visible
again (focus and window changes do not). The image installs
`images/console/labwc/rc.xml` root-owned and read-only at
`/usr/local/lib/oc-session/labwc` (dir 0555, file 0444) and starts labwc with
`-C /usr/local/lib/oc-session/labwc` (no `-m`: configs in the session or
profile HOME cannot add to or replace it); the same file keeps the launcher
always on top and has labwc's default keybinds plus `F24` bound to
`HideCursor`. `oc-vkbd-hold`
sends a US evdev keymap through the virtual
keyboard protocol and presses `F24` once at start and again whenever an
`ext_idle_notification_v1` with a 3 s timeout reports input idle
(`get_input_idle_notification`, which ignores idle inhibitors); the key is
consumed by the compositor keybind and never reaches clients. No pointer
device, new capability, extra process or extra supervisor is added, and
pointer events, pointer locks and client-drawn cursors are never filtered or
altered. The launcher's old blank GDK cursor was removed; `tokens.css`
overrides the page's `cursor: none` so the compositor cursor can show while a
mouse moves. If `ext_idle_notifier_v1` is unavailable the helper fails visibly
and the supervisor retries. The helper used 0.00% of a core in a 30 s sample
(one consumed key press/release per idle period; no pointer polling).

### Source client audio silence (S4/S8/S13)

Steam's own background clients (`steamwebhelper`, `steam`) must never play
through the captured stream, hidden or seen, from their first sample, while
games of any source and their child processes stay audible. This is a static
pipewire-pulse rule, not a watcher: no polling and no race.

- `images/console/audio/silenced-binaries` is the single data list of exact
  PulseAudio `application.process.binary` names (today `steamwebhelper` and
  `steam`; add another source there and rebuild the image).
- `images/console/audio/pipewire-pulse.conf.in` is PipeWire's session pulse
  config plus two `pulse.cmd` null sinks and one `pulse.rules` entry whose
  matches are generated from that list into `pipewire-pulse.conf` at image
  build time by `audio/build-config.sh`. The rule sets
  `target.object = "oc-silenced"`, `node.dont-move = "true"` and
  `state.restore-target = "false"`. `oc-silenced` (description
  `Open_Console_Silenced`, stereo, `priority.session=-1000`,
  `wireplumber.is-fallback=true`) is the uncaptured target; `oc-fallback`
  (`Open_Console_Fallback`, stereo, `priority.session=-500`) guarantees the
  target sink is never chosen as the default when no Sunshine/real sink is
  present, while staying below every Sunshine/real sink.
- The image installs `/usr/local/lib/oc-session/audio` root-owned read-only
  (directory `0555`, files `0444`) and `session.sh` starts
  `pipewire-pulse -c /usr/local/lib/oc-session/audio/pipewire-pulse.conf`.
  Like labwc's `-C`, `-c` ignores configs and drop-ins in the session or
  profile HOME; the test plants a HOME drop-in that would silence a game and
  checks the config is root-owned and not writable by uid 1000.
- The match uses what the Pulse client reports, so it works across the
  profile's PID namespace (the profile binds the session's pulse socket; the
  test runs copied `pacat` clients in the profile namespace with
  `PULSE_SERVER`). A profile process naming itself `steamwebhelper` only
  silences itself; a game with `application.name = Chromium` and another
  binary, or the launcher, matches nothing and stays on the default capture
  sink. Sunshine captures the default sink monitor and does not capture
  `oc-silenced`; the client still sees a working sink, so it neither stalls
  nor loops. The two low priorities keep the default sink unchanged; the test
  checks `oc-silenced` is not the default even before Sunshine's sink exists,
  that the default is unchanged after streams, after a WirePlumber restart
  (with a seeded restore target) and while Sunshine's stereo and surround
  sinks are added and removed. Two streams at once (both muted, and muted plus audible) are
  checked too: `test.sh` records the captured sink's monitor and asserts
  silence versus signal.

What holds for isolation: profile processes live in their own PID and mount
namespaces, so they cannot see or signal the launcher and do not see
`/run/oc-api` or the session HOME (verified in `test.sh`). Profiles share the
console's X11/Wayland sockets and network namespace by accepted design (L20),
so a profile can still draw windows, listen to the compositor or inject input
through X11/Wayland like any game; it cannot read or alter launcher files or
kill it.

## Container contract (L16/L20)

- Container name `open-console-<n>`, labels `open-console.console=<n>`,
  `open-console.version`, `open-console.profiles=<ids>`,
  `open-console.games=<ids>` (local games mounted at start) and
  `open-console.contract=5` (the image declares the matching
  `OC_IMAGE_CONTRACT=5` and `ocd` passes `OC_CONTRACT=5`).
- Environment: `OC_CONSOLE=<n>`, `OC_PORT=<base port>` (console n =
  `28989 + 100*(n-1)` (below the default Linux ephemeral range)), `OC_NAME=<Sunshine display name>`,
  `OC_SLOT_TAG=oc-console-<n>`, `OC_SLOT_GID=<2010 + n>`, and `TZ=<host IANA timezone name>`
  (resolved by `ocd` from the host `TZ`/`/etc/timezone`/`/etc/localtime`; only the name is
  passed, no host path is mounted, and the image ships `tzdata`). The session and
  launcher inherit it so the launcher clock and game times use the PC local time.
- Mounts:
  - `/var/lib/oc-slot` (read-write console state, split below)
  - `/run/oc-profiles` with `<id>/home`, `<id>/lib-upper`, `<id>/lib-work`
    and `<id>/.steamapps-v2` (private-lower format marker). The profile's
    Steam library data lives in `lib-upper`: `compatdata/`, `shadercache/`,
    `workshop/`, `temp/`, `downloading/`, `sourcemods/` and
    `libraryfolders.vdf` (created safely, owned by uid 1000; the registered
    profile HOME stays where the host registered it; profiles added later
    appear after the console restarts). Host paths are
    `<data_dir>/profiles/<id>/lib-upper/...`; the old `<id>/compatdata` and
    `<id>/shadercache` host directories are no longer mounted or used.
  - `/run/oc-library` (the PC's `steamapps`, read-only)
  - `/run/oc-games/<id>` (each local game folder, read-only), `/run/oc-games-meta`
    (local launch metadata written by `ocd`, read-only) and
    `/run/oc-compat-tools` (the PC Steam root's `compatibilitytools.d`,
    read-only; empty tmpfs when absent). Session and profiles detach these
    views fail-closed; profiles mount game overlays at `/games/<id>`,
    per-game prefixes at `/local-games/<id>/compatdata` (the per-game parent
    `lib-upper/local/<id>` is bound at `/local-games/<id>`, so `ocd` can
    install a missing prefix atomically while the profile is mounted; `ocd`
    builds it in its own hidden temp under the profile directory, never inside
    the bound slot view) and
    read-only metadata at `/local-games/config`.
  - `/run/oc-host-dev` (host `/dev`, read-only; broker only)
  - `/run/oc-api` (optional; the host's slot-scoped `ocd` socket directory,
    mounted read-only as a directory). When present it is visible and
    connectable to the session, including a socket recreated on the host
    after the console started, and never to profiles (each profile namespace
    detaches it and its self-check proves the path is empty). A console
    started without this mount still works.
- Runtime expectations (from the spikes): `--init --userns=keep-id --user 0
  --security-opt no-new-privileges --cap-add SYS_ADMIN
  --device /dev/uhid --device nvidia.com/gpu=all --network=pasta --shm-size=1g --ulimit host`,
  plus the published Sunshine ports and the 32-bit NVIDIA library binds.
  The Sunshine web UI port (base+1) must be published on **127.0.0.1 only**
  (never the LAN); profiles share the network namespace with their own
  console session by accepted design, but the LAN firewall helper leaves the
  web UI closed.
- Console state layout inside `/var/lib/oc-slot` (host:
  `$XDG_DATA_HOME/open-console/consoles/<n>/`):
  - `root/machine-id`: generated once per console, bind-mounted over
    `/etc/machine-id`, never baked into the image and never visible to the
    session.
  - `session/`: Sunshine identity/config, logs and
    `session/sunshine-web-password` — a random 48-hex-character password
    generated once, mode `0600`, owned by the host user (container uid 1000),
    never printed in logs. `ocd` reads it as the host user for the web UI;
    web UI username is `slot`. Profiles never see `session/`; the session never
    sees `root/`.
  - The entrypoint never chowns or chmods the `/var/lib/oc-slot` mount root
    itself: it stays owned by the host user (mode unchanged, so `ocd` can
    chmod it or start the console again). Only `root/` and `session/` are
    restricted, created safely and refusing symlinks/non-directories. A state
    directory left by 5e2f6f2 starts without migration.
- The session runs in its own mount, PID and `/proc` namespace with only
  `session/` visible as HOME; `oc-reaper` is PID 1 of that namespace and reaps
  orphaned children. The root entrypoint keeps `root/` and the
  profile/library/host-dev views out of it; profile processes see neither
  console state directory.
- Exit status: a crashed session makes the console exit with the session's
  non-zero status; a requested stop (TERM or INT) exits 0. On TERM/INT the
  root entrypoint first runs `oc-profile stop` (no forced timeout: the client
  keeps its own 60 s graceful deadline from the first shutdown request) with
  an 80 s lock wait (so it joins an in-flight close-game holding the helper
  lock) under a `timeout --kill-after=2 90` outer bound; if the lock is still
  held or the helper fails it continues anyway, then stops the session.
  **Bounds by layer** (each outer one outlasts the inner): image client close
  60 s + 6 s TERM/KILL escalation < `oc-profile stop` default 70 s < helper
  lock wait 80 s < root stop outer 90 s < ocd profile stop/release/switch exec
  limit 100 s < `podman stop -t 105` < console stop command limit 115 s. The
  launcher budgets 100 s for close-game and 130 s for release, so ocd's
  release answer arrives within 120 s. An explicit `oc-profile stop
  --timeout <s>` stays forced and keeps that value.
- Local games (T9): `sources/local` resolves the configured Proton tool and
  its required Steam Linux Runtime from the PC library's appmanifest, then runs
  Proton in the profile namespaces with the pressure-vessel mounts for
  `/games`, `/local-games`, `/library` and `/compat-tools`. `oc-game-watch`'s
  `p` rule tracks the Windows game processes launched after the baseline
  (ignoring Wine service helpers; a local game has no source client at all),
  so wrappers
  may exit or re-parent while the game keeps running, and a lingering
  `winedevice.exe`/`wineserver` does not keep the game `running`. Rule parsing
  is shared: `tree` (default), `m:...` (Steam recognition, required tokens and
  `!token` exclusions evaluated from the matched program token to the next
  `--`, plus optional `:a:<alive token>` source liveness) and `p` (local
  Proton launch session and game-folder/executable roots). The same state file
  and guard record hold both sides' fields (`source`, `id`, `rule`, `ever`,
  `launch_sid`, baseline/tracked `(pid, start, session)` entries and the
  Steam attention fields); `p` and `m:` are parsed independently and the
  unrelated fields stay zero/ignored. Old state files written before
  `launch_sid` or `p` existed still load safely: missing fields default to
  zero/`tree`, and a local `p` record recovers its launch session from the
  live profile processes after a watcher restart.
- Game watcher: one long-lived source-neutral `oc-game-watch` per console,
  supervised with the same bounded log helper and restarted with backoff. It
  runs as root of the slot user namespace in the container's root mount
  namespace, scans only the active profile's process tree, and keeps
  `/run/oc-ctl/game-state` for `oc-profile status --json` and daemon restarts.
  Its Steam source reader (one small helper dropped to uid 1000 inside the
  profile mount namespace) follows `console_log.txt`, `bootstrap_log.txt`,
  `steamui_login.txt` and `shader_log.txt` incrementally, following rotation
  and truncation while refusing symlinks, FIFOs and unbounded lines, and only
  counts lines newer than the client's start. It reads `[YYYY-MM-DD HH:MM:SS] `
  lines from the real Steam logs as data rules: bootstrap lines
  (`Startup - updater built` and `Update complete, launching Steam...` ->
  `starting_client`; only `Found pending update`, `Downloading update` and
  `Downloading update (N of M KB)...` (with progress), `Installing update` and
  `Extracting package` -> `updating_client`; `Checking for available updates`
  and `Downloading manifest` are ignored), console
  `Client version:`/`Console Log Start` and login `SetLoginState: Success - OK`,
  `GameAction [AppID <id>, ActionID N]` tasks (`SynchronizingCloud`/`Stats` ->
  `syncing`, `DownloadingDepots` -> `installing`, `ProcessingInstallScript` ->
  `installing` only after about 3 s (kept previous/launching if shorter),
  `ProcessingShaderCache` -> `preparing_graphics`, `CreatingProcess` and others
  -> `launching`), `ExecuteSteamURL` accepted -> `launching`, and shader log
  `Still replaying <appid> (NN%, ...)` progress and `Done with replay`. It
  emits optional `stage` and `progress` (0-100, only with a stage; progress
  reports at most about one per second) and never sends an identical report.
  On changes it reports to the host `ocd` over the slot socket
  (`/run/oc-api/ocd.sock`, `POST /session/game-state`); `ocd` validates and
  bounds those untrusted reports (a mismatched report changes nothing, so the
  worst a hostile game can do is misreport its own console's state). The
  watcher never reads window names and stays idle-cheap (no per-tick podman
  exec, no busy loop).
- Supervision and bounded logs: PipeWire/WirePlumber/pulse and the input
  broker restart with exponential backoff (1 s doubling to 30 s) through
  `oc-supervise.sh`. While a service runs, its output streams through a FIFO
  into the compiled `oc-log-cap` helper, which writes each `read(2)` result
  immediately and keeps the log at or below the cap at every instant (default
  1 MiB; when the cap would be exceeded it trims to about half, cutting at a
  line start, or keeps the newest bytes when there is no newline). A write
  error (for example a full disk) does not disable logging for good: the
  helper keeps draining so the service never blocks or gets SIGPIPE, and
  retries on later data. On stop the supervisor stops the
  writer, closes the pipe and lets the helper reach EOF (bounded) before any
  signal, so the last line survives; it keeps the child's exit status and
  reaps the helper/service groups without orphans. Long-running
  labwc/Sunshine output is capped by the same helper; total log storage per
  console is bounded. The broker log is root-only at `/run/oc-ctl/broker.log`.
  On restart the broker detaches stale binds from `/dev/input/event*`,
  `/dev/.oc-input/event*` and `/dev/hidraw*` left by the previous run, unlinks
  stale published symlinks and removes placeholders/targets before publishing
  this run's devices; it still refuses any `HOST_DEV` that is not `devtmpfs`.
- Input nodes (T6f/L86, T14/L24): the broker binds only this console's tagged
  `event` nodes into shared `/dev`; hidraw nodes are never bound into the
  container, for the session or for profiles, so neither Steam nor a game can
  open the pad's hidraw device (the emulated Xbox One pad needs only evdev,
  including rumble; a DualSense-type pad would need this revisited). Each
  tagged node is first bind-mounted and verified (character device,
  major:minor, sysfs tag, non-revoked mode) in root-only
  `/run/oc-ctl/broker-stage`, moved to root-owned `/dev/.oc-input/eventN`
  (mode 0711), verified again there, and only then published atomically as a
  symlink `/dev/input/eventN -> /dev/.oc-input/eventN`. Consumers watching
  `/dev/input` with inotify (pressure-vessel Wine's winebus, SDL when udevd is
  bypassed) get one `IN_CREATE` whose path already opens as the character
  device; creating a regular placeholder and binding over it gave an
  `IN_CREATE` with an empty file and no later directory event. On removal the
  symlink is unlinked first (`IN_DELETE`), then the hidden mount is detached
  and its placeholder removed. A failed verification leaves nothing in either
  directory; an event number reused by another slot's pad or a host device is
  never published and any old symlink/mount is withdrawn; stale symlinks,
  targets and legacy placeholder files are cleaned at broker start; uid 1000
  cannot create, replace or remove entries in `/dev/input` or
  `/dev/.oc-input`. The hidden mount propagates through the shared `/dev` into
  the session, profiles and nested pressure-vessel/bwrap `--dev-bind /dev /dev`
  namespaces. Path-based readers (Wine, SDL, Steam, the launcher's `evdev`
  reader) follow the symlink and stat/fstat the character device. The launcher reads
  the event node and holds `EVIOCGRAB` whenever it is in front, releasing it
  when it gives way, on exit and on crash (the kernel releases open fds). A
  pad counts as resting when every button is up, hats are zero, sticks are
  within 8000 of centre (below the 12000 navigation dead zone, both scaled to
  the device's reported axis range) and triggers are within 10% of their
  range; the launcher reads the current key/axis state with `EVIOCGKEY` and
  `EVIOCGABS` when a pad opens and after every grab change. It waits for the
  resting state before taking or releasing the grab, but hands over after at
  most 1 s in either direction whatever is held, so drift or a stuck button
  never locks the pad. While the launcher is in front and still waiting for
  the grab, every input except the SELECT+START chord is withheld; after the
  1 s hand-over input still works even if the grab keeps failing. A button
  held through a forced hand-over is suppressed in front until released and
  pressed again; the game sees no press for a
  button held when the grab is released (the kernel does not synthesize
  releases or presses, and events during a grab are only delivered to the
  grab client). The SELECT+START chord is independent of drift, a stuck
  third button, two pads or hot-plug. A pad appearing while the launcher is in
  front is scanned and grabbed before its events are read (or after the same
  bounded wait if a button is held). The host udev rule still carries its
  hidraw lines and groups (installed state is unchanged), but its hidraw
  assignments are unused by the console; the event nodes still use the
  per-console groups. Stale hidraw binds left in `/dev` by an earlier image
  version are still cleaned at broker start.
- Stream supervision: readiness is reported only after labwc is up (Wayland
  socket and live process) and Sunshine has started. Labwc and Sunshine are
  checked throughout startup and monitored for the whole session; if either
  exits at any point, the session ends with a non-zero status. Every end-path
  wait is bounded and followed by SIGKILL, so the console exits non-zero
  promptly and `ocd` sees it gone instead of a frozen stream.

## Helper (`oc-profile`, run as root via `podman exec -u 0`)

Profile ids are exactly `[a-z0-9][a-z0-9_-]{0,31}` (the helper revalidates the
id inside the container).

| Command | Behaviour |
| --- | --- |
| `oc-profile pick <id>` | Stop the active profile (if any) with the ordinary default stop (joins the shared client close), clean its Play layer, create the profile's fresh mount+PID namespace and private runtime dir, self-check the view, drop to uid 1000 (`no_new_privs`, empty bounding set) and start the idle profile session (own D-Bus session + reaper, no Steam). The helper lock wait is 80 s, so a pick/release while a close-game is in flight waits for it and succeeds (never a 30 s wait then refusal). |
| `oc-profile launch <source> <game>` | Refuse with no active profile; first source `steam <appid>` (numeric appid). A new source adds one validation branch in `oc-profile` and its adapter script under `/usr/local/lib/oc-profile/sources/<source>` (tested by the test image's `cmd` source); unknown sources still fail rc 2. Before starting launch, `oc-profile` writes the game intent, its recognition rule and its source rule to the watcher and waits for acknowledgement: Steam's rule lives in that source branch (`m:reaper:SteamLaunch:AppId=<id>:!Install=1:a:-gamepadui`; processes whose argv basename is `reaper` carrying `SteamLaunch` and `AppId=<id>`, with Steam's `-gamepadui` client as source liveness; a `!<token>` pattern excludes processes carrying that exact token before the first `--`, so Steam's `Install=1` install-script helper is never counted as the game or its end), source rule `steam-log` (stages, waits and failures in Steam's launch logs), any other source uses the default `tree` rule (new PIDs in the active profile tree relative to a baseline taken at launch, so it also catches games after an early-exiting wrapper) and no source log rule. Root `nsenter`s the profile's pinned mount+PID namespaces, executes `launch.sh` as uid 1000 with the profile groups, clean env, no caps and no inherited root fds, under a timeout. That script seeds `libraryfolders.vdf` with `/library` and sets `PRESSURE_VESSEL_VARIABLE_DIR` under the profile HOME. Nothing starts Steam at pick: a source client lives only while its game lives. **Cold Steam:** passes the URL on Steam's own command line (`steam -gamepadui steam://rungameid/<appid>`), records `~/.local/share/Steam/logs/console_log.txt` position/identity, checks Steam stays alive briefly, starts a bounded background watcher inside the profile namespaces and returns the distinct success `Steam is starting, launch queued` without holding the helper lock through a slow boot. The watcher follows `console_log.txt` rotation and truncation and a client self-update restart with a new `-gamepadui` pid (updating the pidfile and following it; it gives up after 2 s with no replacement), waits up to 180 s for a new `ExecuteSteamURL` or `GameAction [AppID <appid>` line, and if the real main-process `ExecCommandLine` line containing `-gamepadui` appears (with a 10 s grace) but no URL arrived resends once. If Steam answers (delivers the game or logs a launch failure) before the brief alive check ends, the launch still returns queued; the watcher owns the outcome. A second launch while that cold Steam is still booting returns the distinct success `Steam is starting, launch already queued` immediately without sending another request (if the pending launch was already delivered, it proceeds as warm); a launch for a different game while the launch is still pending fails immediately with a clear one-line error. **Warm Steam:** only while a client is already alive with its game; sends `steam steam://rungameid/<appid>` to completion (bounded, 5 s), waits 3 s for a new confirmation line, resends once if absent, and waits 4 s more; failure/exits/hang fail closed. Log reads are bounded, regular-file-only, non-symlink and timeout-guarded. Success means **handed to Steam** (or queued), not that the game started. Launch never starts the game process itself; it sends at most one automatic resend of the same request (warm Steam after 3 s without a confirmation line, cold watcher once after Steam logs it is up plus a 10 s grace). Because a slow Steam can still receive both the original request and that resend, Open Console does not guarantee that Steam sees a request only once; Steam decides whether a repeated request starts or focuses the game. A new source adds one validation branch and one launch-script case. |
| `oc-profile close-game [--timeout <s>]` | Ends the launched game and then closes its source client completely (T11), never the profile or the console. `--timeout` is decimal seconds (leading zeros work), range 0..3600, default 10. Refused rc 2 with a one-line error when no game is active (including just after the game ended). `running`: asks each tracked game process to end once (SIGTERM, including children it starts meanwhile), waits up to `<s>`, then forces SIGKILL and confirms the tracked processes are gone (`outcome=closed`); only then begins the client shutdown (never while the game's own processes still live, except a forced profile stop). `opening`: runs the source-side cancellation next to launch (`close-game.sh`; for Steam it stops the local cold-launch watcher/resend and removes the pending record), closes the client the same way, and reports `outcome=cancel_requested` once the client is gone; the watcher keeps an on-disk guard that closes a late start unseen. The client close reports `closing` + `closing_client` (local games have no client and only use `closing_game`), and ended keeps `exited` (or `failed` for a failed opening, with the safe message); `ocd` turns a player close into `closed`. The answer is written only once all client processes are gone. |
| `oc-profile stop [--timeout <s>]` | `--timeout` is decimal seconds (leading zeros like `09` work), range 0..3600, validated before locking or changing state. Without `--timeout` the default outer bound is 70 s and the shared client close keeps its own 60 s graceful deadline from the first shutdown request (`CLIENT_CLOSE_TIMEOUT_SECS`), even when this call joins a close already in flight; an explicit `--timeout <s>` stays forced (both the client close and the outer bound keep `<s>`). Uses the same shared client shutdown implementation as close-game (`oc-game-watch --client-stop --forced`, one flock and one shared close across concurrent requests): ask Steam to shut down via nsenter+uid-1000, wait for all client processes to be gone, then TERM/KILL if needed; after that stops the profile session and kills the profile PID namespace, confirming nothing survives. A survivor fails closed (rc 5) and the profile stays active. On success it also clears the watcher game state silently. `stop.sh` is only a thin wrapper around that shared implementation. |
| `oc-profile status --json` | Valid JSON with required keys: `{"profile":<id|null>,"running":<bool>,"session_ready":<bool>,"busy":<bool>,"game_state_known":<bool>,"game":<game|null>}`. `game` is `{"source":<string>,"id":<string>,"state":"opening"|"running"|"closing"}` with optional `"stage"` (one of `starting_client`, `updating_client`, `signing_in`, `syncing`, `installing`, `preparing_graphics`, `launching`, `closing_game`, `closing_client`), `"progress"` (integer 0-100, present only with a stage), `"attention":true` while the source needs an answer, or null; `ocd` uses it to restore the game after a daemon restart and as a reconciliation fallback. `busy` is true while another `pick`/`launch`/`close-game`/`stop` holds the helper lock; status tries the lock without waiting, never blocks and never makes a concurrent operation fail. While a `pick` is in flight or after the helper was killed mid-pick before `active` was written, the pending profile is reported as `profile=<id>`, `running=false` and `busy=false` when the lock is free; `stop` cleans its processes, mounts and pins so the next `pick` works. |

Exit codes: `0` ok, `2` usage or state, `3` profile not mounted, `4` setup
failed, `5` stray state (untracked profile process, stale pins or surviving
stop). Errors are one clear line on stderr. `pick`, `launch`, `close-game`, `stop` and the watcher state updates are
serialized by a bounded `flock` inside the container (the watcher itself only
talks to the helper through the small `/run/oc-ctl/game-*` control files); a
lock timeout is a one-line error. There is no file channel between root and a profile. Profile
processes run as uid 1000 with `NoNewPrivs=1` and `CapBnd=0`; zombies are not
counted as alive, and stray detection uses session/profile PID-namespace
ancestry so session children (including nested sandbox namespaces) are not
mistaken for profile leftovers.

### Library Play mode

`/library/steamapps` is one overlay whose **private lower** is a fresh
per-profile tmpfs at `/run/oc-ctl/steamapps-lower` containing only copies of
the PC's `appmanifest_*.acf` files and an empty `common/` mount point. The
upper is the profile's `lib-upper`; all writable library data
(`compatdata/`, `shadercache/`, `workshop/`, `temp/`, `downloading/`,
`sourcemods/`, `libraryfolders.vdf`) lives in that same upper and mount, so
Steam's writes and renames between them (for example `downloading/` or
`temp/` into `shadercache/` or `workshop/content/`) stay on one filesystem and
never hit `EXDEV`. `common/` is a read-only bind of the PC library's `common`
on top of the overlay, except each Steam tool directory listed by
`tool-dirs.sh` (its rule now lives in `tool-state.sh`: Proton, Steam Linux
Runtime, Steamworks Shared), which gets a small writable overlay into the
profile layer. Game file writes fail with `EROFS`; the real library stays
byte-identical.

- Because the PC's other `steamapps` entries are not in the private lower,
  they are hidden by construction: PC `compatdata/`, `shadercache/`,
  `workshop/`, `temp/`, `downloading/`, `sourcemods/`, `libraryfolders.vdf`
  and any other PC library file except appmanifests and `common/` are never
  visible. The profile's own corresponding directories are empty initially,
  writable and persistent in `lib-upper`; pressure-vessel/Proton get a
  writable `compatdata/<appid>`.
- What remains visible from the PC: `common/` (read-only; needed to run games
  and tool dirs) and the `appmanifest_*.acf` copies (needed by Steam to know
  what is installed and launch it; they include the PC account's `LastOwner`
  field). `libraryfolders.vdf` is the profile's own writable file (plain
  writes and temp+rename work); the profile also seeds its own
  `libraryfolders.vdf` in its HOME.
- Self-checks before dropping privileges require the overlay lower/upper to
  match the private lower and `lib-upper`, the profile data directories to be
  present/writable by uid 1000 with no separate mount on them, the private
  lower to contain only appmanifests plus empty `common/`, and the detached
  PC view to have no per-user data.
- Existing `lib-upper` compatibility: new profiles get `<id>/.steamapps-v2`
  automatically. If that marker is absent and `lib-upper` is non-empty (or an
  old `<id>/compatdata` or `<id>/shadercache` directory has data), setup
  fails closed rather than mixing old copied-up PC saves/cache: archive those
  directories and retry to start the profile with clean private data. `pick`
  runs this shared check before stopping the active profile or cleaning any
  part of the layer (`setup-a.sh --check-legacy`), and `setup-a.sh` applies
  the same rule again just before mounting; a refused legacy layer is left
  byte-for-byte untouched, including whiteouts and xattrs.

On `pick`, stale game `appmanifest_*.acf` copies, symlinks, FIFOs and overlay
whiteouts in the profile layer are removed so the PC's real manifests are
never hidden. Overlay whiteout/opaque markers hiding `common/` or tool
directories are cleared; saves in `lib-upper` are never deleted.

**Steam tool manifest/files coherence (W4).** A Steam tool's manifest and its
files always come from the same side; this applies only to the tools with a
writable overlay selected by `tool-dirs.sh`'s rule, never to games (a game's
manifest is always the PC's). When tool overlays are first used, `setup-a.sh`
calls `tool-state.sh ensure-records` once with every mounted tool, recording
`appid`, `installdir`, `buildid` and the sorted `InstalledDepots`
depot/manifest pairs in `<profile>/.tool-state/<appid>.rec` (not timestamps,
`StateFlags` or `TargetBuildID`, which the PC's Steam rewrites on its own).
`ensure-record` remains for a single tool. On `pick`, `tool-state.sh clean`
keeps a tool's profile copy `lib-upper/common/<tool>` together with the
profile's `appmanifest_<appid>.acf` only while both hold: the PC's current
installed version still matches the record, and the profile manifest says
fully installed with no update half done (`StateFlags` exactly the
fully-installed bit 4, `TargetBuildID` absent, `0` or equal to `buildid`; real
Steam writes `TargetBuildID "0"` for a fully installed app with nothing
pending). If no profile manifest exists, the PC's manifest applies (allowing
its pending-update flag 2, never half-done flags). Otherwise it drops both
sides for that tool — its `lib-upper/common/<tool>` content, its profile
manifest, its `lib-work/tools/<tool>` overlay work dir and
`downloading/<appid>` leftovers — and the next setup starts again from the
PC's. An existing profile without a record (today's state) is dropped once
this way. A profile-side tool update released normally stays kept across picks
while the PC base is unchanged; a PC tool update drops the profile copy even
if it happened while the profile was active; a console killed during a tool
update leaves a manifest that is not clean (or no manifest) and the next pick
drops it. If a tool is gone from the PC and `clean` was killed right after
unlinking its record, the orphan copy left under `common/` is collected by a
later pick when the image itself identifies it as a Steam tool copy by the
tool-directory name rule (Proton, SteamLinuxRuntime, Steamworks Shared); game
copies (for example `Proton Game`) never match and are never touched. The
record is unlinked before anything moves, dropped entries are renamed on the
same filesystem into `<profile>/.tool-trash/` (labels not user names) and
purged in a detached background process or on the next pick. Leftover trash is
also freed by the next pick before it creates or fills a new trash bundle, so
a filesystem full of leftovers (blocks or inodes) still completes the pick;
the trash lock is the directory itself, so no new inode is needed to clean.
The normal case with no leftovers only pays a cheap check. Hostile entries
(symlinks, whiteouts, FIFOs, odd installdirs) are refused/ignored as before.
Only re-downloadable tool files are moved; game files, `compatdata`,
`shadercache`, saves and the PC library are never touched. Every PC manifest
is parsed once per script step in one awk process (`clean`, `dirs`,
`ensure-records`), whatever the number of tools or games, with the profile's
own manifests batch-parsed too and a per-file bounded fallback; `tool-state.sh`
is also the direct implementation behind `tool-dirs.sh`.

Layer traversal and `tool-dirs.sh` use NUL-delimited paths so file names with
newlines cannot redirect cleanup or tool mounts outside the layer.
Symlinks in any component that setup would create, chown or mount under
`lib-upper`/`lib-work` are refused fail-closed (rc 4). Root never opens,
creates, chmods, chowns or mounts through a path uid 1000 can alter while a
profile can still be running: socket binds use `openat2` without symlink
following and require a real Unix socket; launch/stop run after dropping to
uid 1000 in the profile namespaces.

### Game state and closing (T6b2)

`ocd` tracks one optional `game` per session (`source`, `id`, optional `name`,
`state` `opening` | `running` | `closing`, optional `attention`). Launching sets `opening`; it never
turns into `failed` by time alone. `failed` means the source or launch is known
to have ended before the game ran: for Steam, its process was seen and then
stayed continuously absent for the grace (`SOURCE_GONE_GRACE_MS`, 5 s; the
root-only test file `/run/oc-ctl/test-source-gone-grace-ms` shortens it in
tests) measured from the last client process: a lingering launch helper never
extends that grace; the client's own start-up/re-exec gap (first process gone,
a gap with no matching process, then a new pid) is thereby not a death, and any
reappearance (new pid, client self-restart, update restart of a longer gap
while `updating_client`) resets the grace. Once an update is seen in an
opening, the absence gets the longer but finite grace (`UPDATE_GONE_GRACE_MS`,
15 s; the root-only test file `/run/oc-ctl/test-update-gone-grace-ms` shortens
it in tests) for the rest of that opening, including after the restarted
client appears and until the game runs (persisted across a watcher restart),
so a real update restart passes while Steam killed during or after the update
fails the opening after exactly that grace; or a launch-log `LaunchApp failed
with AppError_*` line (or `changed task to Failed`) for the current appid and
latest action appeared after the launch request; Steam's `Install=1` helper
never counts as the game or its end; for the
tree rule, the launch helper ended and the launched command never appeared. The
failure report to `ocd` carries the source-neutral message `the game could not
be opened` (never a host path or Steam error text), and the launcher shows
`game_failed` with «No se pudo abrir el juego. Inténtalo de nuevo en un momento.»
and retry. The watcher polls every 20 ms while `opening` so short-lived launchers
are seen, and every 250 ms while a game is tracked. A launcher that lives and
dies entirely between two scans can still be missed on Steam: the opening then
stays until the source dies or the player cancels, and cancelling always works.
For the tree rule the end of the launched command settles the opening (`exited`).

Closing a running game asks each tracked process once (SIGTERM), includes
processes spawned during the wait, waits the timeout and then forces SIGKILL;
every `closing` ends in bounded time. Steam's daemon is never in that set, so
the game close leaves it alone until the game's processes are gone. T11 source
client lifecycle: a source client lives only while its game lives. Opening a
Steam game starts the client cold (nothing at pick); the opening stages come
from the real Steam logs as data rules (`starting_client`, `updating_client`,
`signing_in`, `syncing`, `installing`, `preparing_graphics`, `launching`) and
`progress` (0-100 only with a stage, progress reports at most about one per
second; identical reports are never sent). Local games have no client and at
most `launching` and `closing_game`. A game that ends by itself goes
`running` -> `closing`+`closing_client` -> `ended` reason `exited`; a player
close goes `closing`+`closing_game` -> `closing`+`closing_client` -> `ended`
reason `exited` which `ocd` reports as `closed` (a failed opening stays
`failed` with its safe message). A cancelled or failed opening closes the
client the same way before ending and `oc-profile close-game` answers only
when all client processes are gone; the watcher keeps an on-disk guard that
closes a late real game start unseen, never showing it as running.

The client close is one implementation shared by the watcher and
`oc-profile stop` / container stop (`oc-game-watch --client-stop`): one flock
and one shared close, concurrent close-game/stop/container-stop requests join
it and never send a second shutdown request or deadlock; it never begins the
shutdown while the game's own processes still live, except a forced profile
stop, which keeps its own bound. While the client is replacing its own files
(`updating_client` seen and not finished, kept on disk through the closing
stage) it waits for the update to end inside the same bound before asking
Steam to shut down; if the client dies during that update with no process at
all, the absence is bounded by the same longer update grace
(`UPDATE_GONE_GRACE_MS`, 15 s) instead of hanging until the close bound. It
asks `steam -shutdown` through nsenter + uid 1000 and repeats that request only
at 1 s while the client is still starting (not listening yet); once it is
listening, at most ONE repeat is sent after 5 s without any sign of closing, so
at most 2 requests reach a listening client. The not-listening state is
explicit on disk even for a client that already ran a game, so a client that
restarts during the close becomes not listening again: the 1 s repeats resume,
the new listening client gets the request again once it listens, and its
listening allowance starts again from zero; every existing close bound stays
unchanged. A main client is recognised by the source rule's alive token
(`a:-gamepadui` for Steam, never a source name), so the source's own
`steam -shutdown` helper is never counted as a main client, and a restart
means a genuinely new main process (a lingering child already present when
the close started is not one). A sign of closing stops repeats:
a partially gone client, all processes gone, or Steam's own accepted-shutdown
log line (`Shutdown` in `bootstrap_log.txt`, read by the same profile-side log
reader, also during a close that starts from `running`), so a normal 4-7 s
close gets exactly one request. Real Steam also writes `Shutdown` in
`bootstrap_log.txt` on every normal start, when the first process hands over
before the second `Startup` line; that line only counts as accepting our
request for the client run that was already listening after a `steam -shutdown`
request was sent (the marker is published before the helper runs), and a later
`Startup` line cancels it. While the client is not listening the 1 s repeats
continue whatever that log says. The reader is freshly snapshotted at the close
start, so a `Shutdown` written before the close began never counts; the
`steam -shutdown` helper itself does not write Startup/Shutdown bootstrap lines
in the real logs and is not confused with the client. The request is only lost
if the client cannot
hear it yet, so a cancel during the start-up gap repeats to the same client run
even after its processes changed (never to a later opening, tracked by the
opening's `run` token in the state and marker files), still one close with the
same 60 s bound from the first request. The end of the close is never declared
from one scan where the client is absent: absence must last the gone grace
(`SOURCE_GONE_GRACE_MS`, 5 s, or 1 s once a shutdown request was heard while
the client was listening, or the update grace while `updating_client` has no
client process at all), so a restarting client in a gap is waited for and
closed too, while a Steam that really died during opening ends as failed soon
after the opening grace (the opening grace was already observed). It waits until every
Steam client process is really gone (helpers included; Steam uploads its cloud
save inside that wait), bounded 60 s from the first shutdown request
(`CLIENT_CLOSE_TIMEOUT_SECS`, not restarted by joining; the root-only file
`/run/oc-ctl/test-client-close-timeout-ms` shortens it in tests), then sends
TERM, waits 1 s, then KILL, logging each step truthfully to `game-watch.log` (a
forced kill is never logged as closed gracefully). `launch.sh` uses the same
gone grace for its client alive checks (following a new pid), measured with
monotonic `/proc/uptime` seconds instead of wall-clock time, and a watcher
restart that reloads `seen_alive` starts the opening grace again instead of
failing on its first scan. A launch that fails or times out after starting the
client closes it the same way before reporting the failure.
The next opening starts from zero: no stale pid, pending file, log offsets or
old window state, and leftover client helpers never make hot Steam look alive.
Cancelling an opening runs the source-side cancellation next to launch (Steam
cannot unsend a URL already handed over), closes the client, and reports
`outcome=cancel_requested` (or `closed` for a running game); opening the same
game again removes the guard and starts a new opening; while a running game
closes, any launch is refused (`409 game_running` in `ocd`, `busy` in the
watcher). An ended game's saved state and request are removed. The
cancelled-opening guard ends after 5 minutes, or immediately when any other
game starts, whichever is first (the image suite shortens the TTL through the
root-only test file `/run/oc-ctl/test-guard-ttl-ms`).

The watcher persists what it follows in `/run/oc-ctl/game-state` and
`/run/oc-ctl/game-guard`: source, id, rule, baseline, tracked `(pid, start time,
session, asked)` identities, source/launch state (`launch_sid`, `ever`,
`launch_seen`, Steam attention) and closing deadlines. After a `pkill -KILL`
restart it reloads them, checks process identity by pid and start time (a reused
pid is not mistaken for the old process), continues a closing wait, removes an
ended game, and never brings an ended game back. An older state file without
the newer fields still loads: absent integers default to zero, an absent rule
defaults to `tree`, and a local `p` rule recomputes its launch session from the
running profile processes instead of failing. `<game-state>` remains the
source/id/state/rule record (plus optional attention state) read by
`oc-profile status --json` (a guard is not a game, so status shows
`game:null`). For the Steam source rule (`steam-log`), the watcher starts a
small helper inside the active profile mount namespace (dropped to uid 1000,
one-way pipe to the root watcher) that tails `console_log.txt` from the launch
request and remembers the latest `ActionID` for this appid: lines from another
appid or older action are ignored. Action ids only mean something within one
Steam run: a `Console Log Start` line begins a new numbering (Steam restarts
ids at 1 each time it starts and appends to the same log), both while reading
the existing 1 MiB baseline tail and while following live, so lines of an
earlier run never apply to the current launch. When the current run's start
line is older than the 1 MiB window the window holds only that run's lines; a
line split across the baseline boundary is carried into the live reader and
applied as an old line; log rotation, truncation, a watcher restart and a
launch requested before the start line is written all keep the numbering
correct. A `LaunchApp waiting for user response to
<Step>` line not followed by `continues with user response` reports
`attention:true` after a short delay (15 s by default; a self-answering step
normally answers in under 15 s, so it does not flash Steam; tests shorten the
delay with the root-only hook `/run/oc-ctl/test-attention-delay-ms`);
`ProcessingShaderCache` waiting is not a question (Steam answers it itself,
35-40 s after a driver update) and never raises attention, while real questions
such as licence or launch option waits still do; an automatic continuation,
`Completed`, or the game entering `running` clears it;
a `LaunchApp failed with AppError_*` line (or `changed task to Failed`) for the
current action reports `failed` with the safe message above and ends the
opening. Steps that only take time never end or fail the opening. A waiting
step that persists (a request Steam accepted before its UI was ready whose
interstitial was lost) keeps opening with attention reported; nothing is
resent or restarted (Z3; no safe automatic recovery exists, the player can
cancel or retry). Closing an opening arms the close guard; a same-game relaunch
right after takes a fresh baseline, closes already-running late starts of the
cancelled action unseen and never reuses the guard's baseline or tracked set,
and non-`tree` rules never treat a process that existed before the launch as
the game (Z4). Release/pick/stop clear both. `game_state` survives an `ocd` restart
(restored from `status --json`) and a launcher restart (slot API). Process scans avoid reading every command line on each pass: active
profile membership is cached by pid namespace depth (excluding the session
tree), cmdlines are cached per `(pid, start)` after two matching scans (helper
paths refresh every scan), and only the inner process view is scanned; with 600
game processes the watcher uses about 5% of a core (was about 19%).

Probes in the image suite also cover a zombie child (not counted as live), a
source dying during closing, control characters in names/messages, and stop or
re-pick during closing.

Games started some other way inside Steam's own window are out of scope: they
are not launched by Open Console, so no game state is created or tracked and
`close-game` returns `no_game`; the launcher still follows their windows, but
Open Console will not claim or close them.

## Host input setup

Once per host, the human installs the groups `oc-console-1..8` and the udev
rule; see [`host/README.md`](host/README.md). No agent runs `sudo`.

## Test

```sh
images/console/test.sh
```

The test needs rootless Podman and `python3` on the host, and no GPU, Steam
client, Moonlight or host `/dev/uhid`. It always rebuilds
`localhost/open-console:dev`, then builds a tiny test image over it that
replaces only the console session and `/usr/bin/steam` with stand-ins; every
product script is exercised for real in rootless Podman containers. It uses
`mktemp -d` for fake profiles and a fake library, unique container names, and
removes its containers, test image and temp data on exit. Coverage includes:
all exit codes; isolation (mounts, uid, caps, no-new-privs, other profiles,
host `/dev`, console state); session PID stability across switches; library
Play (EROFS, byte-identical snapshot covering contents/files/dirs/symlinks/
modes, tool-dir detection for Proton, Steam Linux Runtime and Steamworks
Shared, stale appmanifests/whiteouts/opaque/symlinks/FIFOs, saves kept; W4
tool manifest/files coherence with a fake tool manifest and files: kept
together across picks after a profile-side update, dropped on PC update or
half-done update, dropped once without a record, games/saves/caches untouched
byte for byte, interrupted cleanup and trash leftovers, hostile entries and odd
installdir);
graceful stop and timeout kill; stray/surviving state fail-closed; concurrent
pick serialization; `status --json` including `busy` during a slow lock,
after success/failure/killed client; underscore profile ids; machine-id
persistence/difference between consoles; a real-session pixman run that
checks the generated Sunshine password is stored 0600 under `session/`, not
logged, accepted by Sunshine and that `slot/slot` is rejected; L27 P1 state
mount root ownership/chmod/second start/legacy state; P2 helper kills at
pending/ready/pinned; P3 session reaper orphan reaping and prompt container
stop; P4 newline-path whiteout cleanup staying inside the layer; T5e1
slot-API visibility/read-only/connectivity to the session, hiding from
profiles and host socket recreation; cold command-line URL with slow boot and
queued return, warm confirmation with one resend of a dropped request
delivered once, a second launch during a slow cold boot reporting the pending
launch, cold lost-URL background resend using the real `ExecCommandLine` up
marker, request failure, Steam exit and bounded confirmation timeouts;
per-profile saves/cache isolated between profiles and across stop/restart, PC
save and per-user library data hidden, missing PC compatdata/shadercache,
writable persistent private dirs with cross-directory renames and
libraryfolders plain write/temp+rename, legacy lib-upper refused with its
manifest, common/ file, whiteout and opaque xattrs left byte-for-byte
untouched, planted symlinks refused, and library byte-identical; supervised
restart backoff, strict
live log cap under a noisy service and logger-death drain/no-orphan checks;
broker refusal of non-devtmpfs and broker supervision; crashed-session
non-zero exit versus TERM/INT exit 0; and repeated real-pixman kills of labwc
and Sunshine before ready, right after ready and later ending the console
non-zero within bounds, plus requested stop exiting 0. The compiled log helper
is checked for a line visible within 1 s, last-line survival on stop, the cap
under a flood with line-start trimming, full-disk write retry, newest-byte
retention without newlines, and negligible CPU at 20 KB/s. Stop with an
active profile verifies `podman stop -t 40` delivers `-shutdown` and exits 0,
a stop during a launch outwaits the launch lock and still shuts Steam down, a
held lock and a hung Steam both end within the documented bound, and an idle
container stays prompt. T6b2 adds: a fake Steam that starts a game child and
closes with its game; cold start staying `opening` (no time failure) until the
reaper starts; game exit and crash recognized and closing the client; closing
running closes the game then the client; a TERM-ignoring game and its forked
children are asked first, waited and forced; a non-Steam `cmd` source through an
early-exiting wrapper uses the default process-tree rule; Steam dying while
opening ends `failed`, while running it leaves the game tracked until closed;
closing while opening closes the client, reports `cancel_requested` and a guard
closes a late start unseen; profile stop and container stop in `opening`,
`running` and `closing` all clear the game; J1 slow launch stays opening; J2
cancelled/instant/short-lived games; J3 same-game relaunch and late-start guard;
J4 watcher kill/restart in opening, running and closing for both rules, reused
pid identity, cost with 600 processes, one TERM per process, and the extra
probes.

Pointer hiding (L96) adds a separate real-session container: `grim -c`
(wlr-screencopy with `overlay_cursor`, the protocol Sunshine captures through)
captures are left in `/tmp/oc-slot-shots/cursor-*.png`; `test/pngdiff.py`
checks the cursor is absent at start and over the launcher, X11 and Wayland
windows, present after virtual pointer motion, absent again after the 3 s idle
delay, never returns after window open/close or focus changes, and that a
Wayland client holding a locked pointer still receives relative motion
unchanged and draws its own marker while the system cursor hides (the test
image adds `oc-testwayland` and a persistent `oc-testpointer` virtual
pointer).

T6f adds (T11 removed the background source start on pick and its tests):
waiting Steam step raising/clearing attention with report to ocd,
automatic/time-only steps never raising it, a Steam `Install=1` helper (real
reaper argv `Install=1` before `--`) followed by an interstitial wait and then
the real game (stays opening and attention works), `Install=1` then
`LaunchApp failed with AppError_13` (reports `game_failed` with the
source-neutral message and no path), failure then retry in a fresh client run
(action ids restart at 1), an old Failed line from an earlier run or another
appid ignored, cancel during `Install=1` (guard closes the later real start
unseen), watcher restart during `Install=1`, guard 5-minute expiry and reset by
another game, broker binding event nodes only (never hidraw, including hotplug,
stale hidraw binds cleaned, pre-T6f container capabilities, profile cannot open
a hidraw node); T14 adds: broker publication as verified hidden mount plus
atomic symlink (a simulated slow placeholder/bind race fails), an inotify
watcher in the profile and in a nested bwrap `--dev-bind /dev /dev` namespace
started before the pad gets one `IN_CREATE` opening a character device,
disconnect/reconnect with the same and another event number, an event number
reused by another slot's pad or host device never visible, failed verification
leaving nothing, stale symlink/target/placeholders cleaned at broker start,
and uid 1000 unable to write either directory, plus in the real-session
launcher: source window on
games/opening seen behind the launcher with seat focus kept, attention hiding
the launcher to show the source with pad delivered there, `Ver qué está
pasando` + chord return, running without a window showing the `playing` waiting
view with A/B never closing it and the visible menu option, game window after
running taking over, a failed close keeping Error in front with the pad,
closing keeping the launcher seen before ocd reports closing, launcher restart
over a leftover source window, the labwc root-owned -C config, and a real
`oc-profile launch` with fake-steam whose UI only loads while its window has
seat focus. Image checks cover Z3 attention delay/no-flash and Z4 relaunch
right after a cancelled opening; the real-session E2E covers Z1 seen/focus and
focus-dependent fake-steam UI plus a local game running with no Steam client.
T11 adds: pick starts no Steam; a normal opening whose bootstrap log writes
`Startup - updater built` and update checks never reports `updating_client`;
`ProcessingInstallScript` reports `installing` only when it lasts; a lost
first shutdown is asked once more; close-game during an update waits for it;
a failed launch closes its client first; forced kills are not logged as
graceful; close-game on a Closing game consults the helper status; cold
real-log stages (`bootstrap_log.txt`,
`console_log.txt`, `steamui_login.txt`, `shader_log.txt`) and shader progress
with no duplicate reports; `ProcessingShaderCache` wait never raises attention
while a real launch option question does; slow graceful shutdown whose helper
outlives the main pid (close-game answers only when it is gone); a client that
refuses to close gets TERM then KILL with truthful logs within the shortened
bound; a client dying by itself while the game runs still ends the game; a cold
client self-update restart with a new pid reports `updating_client` progress
and opens the game once; close-game twice at once joins one shutdown; profile
change during `closing_client`; container stop during `closing_client`; Steam
absent after pick and while a local game runs; local then Steam then local;
close-game cancels/fails an opening by closing the client; leftover helpers
never look alive and the next opening starts cold; and idle watcher CPU stays
negligible (measured 0.00% of a core).

T6d adds a real-session launcher suite (test image `test/E2E.Containerfile`:
product session kept, only `/usr/bin/steam` replaced by the fake stand-in plus
test-only `grim` and `oc-testwin`) driven by a fake slot API on `/run/oc-api`,
a fake regular pad event file and synthetic X11 game windows in the profile
namespace, with no GPU/Steam/Moonlight: launcher appears by itself with
keyboard focus and no input (container start to page ready measured), profiles
from the API, `oc-image:` 200/404, opening cancel, launching with pad events,
game window comes to front, no input reaches the launcher while a game is in
front (RSS and CPU while game front measured), SELECT+START menu, close from
menu, normal end, crash, launcher killed at profiles/opening_profile/games/
opening_game/playing/menu (restart hidden over a live game), change profile
(closes the game first), ocd socket restart/reconnect, error screen, SIGTERM
clean exit, requested stop exit 0, and screenshots at 1920x1080 and 1280x720
of profiles/games/opening/menu/error left in `/tmp/oc-slot-shots/`. It also
replays the resume defect from the real phone run: a fake Steam client window
(`steam`) plus a game window that iconifies itself on focus loss
(`oc-testwin --iconify-on-focus-loss`, focus stolen by the Steam window under
the menu) across three open-menu -> resume cycles, asserting the game's center
pixel and focus, its X `_NET_WM_STATE` without `HIDDEN`, and that the launcher
log focuses the game and never the Steam client with bounded focus commands.

## What stays unproven until a human runs it

- Real Steam honoring a cold command-line URL after boot and writing the
  expected `ExecCommandLine`/`ExecuteSteamURL`/`GameAction` lines and the four
  real stage logs (`bootstrap_log.txt`, `console_log.txt`, `steamui_login.txt`,
  `shader_log.txt`) with the real stage/progress ordering, plus its warm
  URL-request exit status, slow boot/update timing and client self-update
  restart (the stand-in models these). Also unproven with real Steam: the
  waiting-step attention and `LaunchApp failed` rules against real
  `ShowEula`/`ShowLaunchOption`/`ProcessingShaderCache`/`Install=1`/`AppError_*`
  logs and time-only steps; that real `steam -shutdown` uploads the cloud save
  and exits within the 60 s bound (and its helper process names/shape for the
  all-client-processes wait); TERM then KILL escalation against a real stuck
  client; and that the real client leaves no stale state between openings.
  Real `EVIOCGRAB`: pad
  exclusivity with a real pad, keys held across grab/release, and the pad
  after closing the menu are checked by Nicolas on the PC (T6e); the image
  suite uses fake regular nodes and checks grab policy, broker event-only
  binding and that profiles have no hidraw node. Real Steam launching a game,
  pressure-vessel/Proton writing its profile `compatdata/<appid>` inside the
  profile namespace, Steam's own `-shutdown` with a game running, real Steam
  behavior with hidden PC `workshop`/`temp`/`downloading`/`sourcemods` (now
  the profile's writable `lib-upper` dirs), and migration of an existing
  legacy `lib-upper` (manual archive required).
- Real Steam process shape for game recognition/closing: the stand-in copies
  the recorded `.../steamrt64/reaper SteamLaunch AppId=<id>` launcher and a
  game child, but only Nicolas on the PC can confirm that (a) the real
  reaper/Proton tree appears with that `AppId` and stays below the reaper,
  (b) SIGTERM to the game tree lets a real Proton game save and exit (or is
  ignored and needs the forced SIGKILL), (c) Steam closes completely after
  `close-game` and the next opening starts cold with no stale pid/log/window
  state, and (d) Steam's own windows, dialogs/question timeouts and its
  self-update pid change behave like the stand-in. Also unproven: the
  watcher's report reaching `ocd` over `/run/oc-api/ocd.sock` in a real slot
  (the image suite exercises helper state; `ocd` tests exercise the report
  endpoint), and real games launched from Steam's own window (out of scope,
  expected untracked).
- Real GPU rendering of the Tauri/WebKitGTK launcher on the slot's NVIDIA GPU
  (spike 05 verified WebKitGTK on Wayland with no flags; T6d ran with pixman),
  real Sunshine capture/Moonlight focus and keyboard, real evdev pad hotplug
  and `EVIOCGRAB` kernel exclusivity, Moonlight SELECT+START reaching the slot,
  and the real 1920x1080/1280x720/phone layouts with real game art. The image
  test uses a fake regular pad file, synthetic X11 windows, a fake slot API and
  software rendering at 1920x1080 and 1280x720.
- Real `ocd` talking on `/run/oc-api` (the tests use a host Unix-socket
  server) and real Podman slot-API mount/lifecycle behavior.
- Broker hotplug and stale-bind cleanup against a real `devtmpfs` host `/dev`
  with real `uhid` devices through Steam's pressure-vessel Wine (winebus) and
  an SDL client after a game has started: the image suite uses a fake sysfs,
  `/dev/null`-backed character nodes, a simulated placeholder/bind delay and
  an inotify watcher in the profile and in a nested bwrap `/dev` bind (the
  image has no system SDL library); refusal of a non-devtmpfs view and the
  supervisor/backoff/log-cap loop are also covered. The real pad after game
  start remains T14's owner check.
- Legacy `UHID_CREATE` phys width: this environment's `linux/uhid.h` still
  declares both legacy and `UHID_CREATE2` phys fields as 64 bytes; the shim
  derives each field's limit from that header and asserts the expected sizes
  (it will use 128 for legacy where the header defines that field width).
- Real Sunshine/NVENC streaming with a physical GPU, audio and the Moonlight
  on-screen gamepad after the host udev rule and groups are installed.
- Real Moonlight mouse/touch in the production slot reaches Xwayland through
  Sunshine's XTest fallback (the slot has no `/dev/uinput`); XTest does not
  move labwc's compositor pointer, so real mouse motion showing the pointer is
  proven with the compositor virtual pointer and with Wayland/X11 clients, not
  yet with a phone. T6e should check Moonlight touch/mouse on the PC.
- The host udev rule and groups (not installed by this task).
