# `oc-launcher`

Launcher logic for one console slot, with no window toolkit (no Tauri, GTK or
WebKit): slot client, pure flow state machine, evdev pad, Wayland
foreign-toplevel policy and the page interface T6d builds on. Page code lives
in `launcher/page` (T6c2); the Tauri program lives in T6d.

## Module map

| Module | What it owns |
| --- | --- |
| `wire.rs` | Every wire name and JSON shape against the slot socket, including the T6b2 game-state contract; untrusted-text bounds, opaque game keys and image URLs |
| `state.rs` | Public page state (interface version 1, exactly L74), actions, input events and the closed error-code list |
| `flow.rs` | Pure state machine: events in, state and effects out; no I/O, no clock, no threads |
| `client.rs` | HTTP/1.1 + JSON + WebSocket client over the slot Unix socket, bounded bodies and reconnect/backoff feed |
| `image.rs` | Bounded image cache (entries and bytes) with ETag revalidation and bounded concurrency |
| `pad.rs` | Raw evdev decoder, pure pad policy and `PadHub` over a small `PadBackend` trait; real evdev backend behind the same trait |
| `windows.rs` | Pure `WindowPolicy` (events in, commands/view out) |
| `wayland.rs` | Thin `wlr-foreign-toplevel-management` client over `wayland-client`; only translates protocol events and activation requests |
| `runtime.rs` | Wires everything (tokio tasks, pad thread, details scheduler, image prefetch, window policy) and exposes `Launcher` |
| `bin/oc-launcher-debug.rs` | Debug binary: JSON state lines on stdout, actions/image requests on stdin |

## Interface for T6d

```rust
use oc_launcher::runtime::{Launcher, LauncherConfig};
use oc_launcher::state::{Action, InputEvent, LauncherState};
use oc_launcher::windows::WindowCommand;

let mut config = LauncherConfig::default(); // /run/oc-api/ocd.sock, es, real pad + Wayland
config.locale = "es".into();
let launcher = Launcher::spawn(config);

let state: tokio::sync::watch::Receiver<std::sync::Arc<LauncherState>> = launcher.state();
let mut inputs: tokio::sync::broadcast::Receiver<InputEvent> = launcher.inputs();
let mut window: tokio::sync::broadcast::Receiver<WindowCommand> = launcher.window_commands();
let images = launcher.images(); // ImageLoader, Clone
let queued: bool = launcher.action(Action::PickProfile { id: "a".into() });
let image = images.load("oc-image://...").await?; // LoadedImage { bytes: Arc<[u8]>, content_type }
// launcher.shutdown().await when done
```

- **State watch**: emits the whole typed state on every change. Optional
  fields are omitted when absent (never `null`).
- **Input stream**: emits `up`, `down`, `left`, `right`, `accept`, `back`,
  `prev`, `next`, `menu` only while the launcher is in front, with repeats
  already applied.
- **Actions**: `action()` queues one typed action without blocking; actions
  are JSON-serializable as `{"action":"pick_profile","id":"a"}`,
  `{"action":"launch","key":"..."}`, `{"action":"leave_profile"}`, etc.
  Actions that do not fit the current screen (or `retry` when `error.retry`
  is false) are ignored.
- **Image loader**: answers opaque image URLs from state (`cover?`, `wide?`,
  `logo?`) with bytes and a Media type (`image/jpeg`, `image/png`,
  `image/webp`). It keeps at most 48 entries / 32 MiB, revalidates with
  `If-None-Match`/ETag, runs at most 4 requests at once and never changes
  flow state when it waits or fails.
- **Window commands**: T6d creates its window unmapped with app_id
  `open-console-launcher` and maps/shows it when `ShowLauncher` arrives;
  `window_shown()` is a replay-safe watch of that request (so a subscriber
  starting just after `spawn` cannot miss it).
  `Activate(id)` is handled by the Wayland client for any toplevel, including
  the launcher's own, once its handle appears. T6d still needs the held
  virtual keyboard device from spike 07 for GTK/WebKit focus in headless
  labwc; that belongs to T6d, not this crate.
- For development/tests `LauncherConfig::for_test(path)` disables the real pad
  and Wayland display; `Launcher::spawn_with_pad` injects a fake pad backend.
  Either way the default socket is `/run/oc-api/ocd.sock`; the socket path is
  explicit in config (no production environment override).

### State (version 1)

```json
{
  "version": 1,
  "console": {"name": "TV comedor"},
  "locale": "es",
  "connection": "ok",
  "screen": "games",
  "profiles": [{"id":"a","name":"Perfil A","status":"free"}],
  "profile": {"id":"a","name":"Perfil A"},
  "games": [{
    "key": "g:737465616d:333332333130",
    "source": "steam",
    "name": "LEGO Worlds",
    "installed": true,
    "description": "...",
    "genres": ["Adventure"],
    "developer": "TT Games",
    "images": {"cover":"oc-image://...","wide":"oc-image://..."}
  }],
  "game": {"key":"g:...","name":"LEGO Worlds","state":"opening",
           "stage":"launching","progress":45,"client":"Steam","attention":true},
  "error": {"code":"profile_in_use","retry":true},
  "pad": {"connected": true}
}
```

`screen` is one of `loading`, `profiles`, `opening_profile`, `games`,
`opening_game`, `playing`, `menu`, `closing_game`, `closing_profile`, `error`.
`connection` is `ok` or `reconnecting`. Profile status is `free`, `in_use`
(with optional `where`) or `unavailable`. `game.state` is `opening`,
`running` or `closing`; `game.stage` and `game.progress` are additive (T11):
`stage` is one of `starting_client`, `updating_client`, `signing_in`, `syncing`,
`installing`, `preparing_graphics`, `launching`, `closing_game`,
`closing_client` (unknown values are absent); `progress` is an integer 0-100,
present only with a stage (out of range, wrong type or without a stage is
dropped, never a malformed snapshot). `game.client` is the source's client
display label from the label table (only that table names Steam; absent for
sources without a client, such as local games). Old `ocd` without these fields
keeps working. `game.attention: true` is additive and present while
the source needs an answer from the player (for Steam, a launch-log step
waiting for the user that was not answered at once, reported after a short
delay so a self-answering step does not flash the source window). `game.waiting: true`
and `game.source_window: true` are additive (version stays 1, omitted when
false): `waiting` marks the `playing` waiting view when the launcher is in
front without an eligible game window, and `source_window` says an existing
source/game window can be shown. `show_source()` is valid on `opening_game` and
on `playing`; `open_menu()` is the visible waiting-view equivalent of the pad
chord on `playing`. The pad `menu` chord on every non-playing screen raises the
launcher (`LauncherFront`). `key` and image values are opaque strings: raw
source/id text from the slot is never put into keys or paths; ids are encoded
and lengths bounded.

### Error codes (closed list)

| Code | `retry` | When |
| --- | --- | --- |
| `connection_lost` | true | transport/timeout talking to the slot, or an action attempted while reconnecting |
| `not_ready` | true | slot answered `daemon_not_ready` |
| `games_unavailable` | true | `GET /games` failed on the games screen |
| `profile_in_use` | true | pick answered `profile_in_use` |
| `profile_unavailable` | false | pick/launch answered `profile_not_found`, `profile_may_be_in_use`, `legacy_profile_layer`, `launch_requires_active`, `console_not_active` |
| `profile_missing` | false | pick/launch answered `profile_home_missing`; the page explains the profile folder is unavailable |
| `restart_required` | false | pick/launch answered `profile_not_mounted`, `helper_profile_not_mounted` or launch answered `game_not_available`; the page shows an explicit «needs a restart» message and never a retry |
| `image_update_required` | false | pick/launch answered `contract_mismatch`; the container image on the PC must be updated or rebuilt, restarting the console does not help |
| `game_not_ready` | false | launch answered `game_not_ready` or `game_not_pending` (pending/unavailable game) |
| `game_missing` | false | launch answered `game_not_found`, `invalid_game_source` or `invalid_game_id` |
| `pick_failed` | true | any other pick failure (page has its own text, never the generic error) |
| `release_failed` | true | `DELETE /session/profile` failed |
| `launch_failed` | true | any other launch failure (page has its own text, never the generic error) |
| `game_running` | false | launch answered `game_running` |
| `game_failed` | true | ended event with reason `failed` outside a requested close (page text: «No se pudo abrir el juego. Inténtalo de nuevo en un momento.» / «The game could not be opened. Try again in a moment.») |
| `close_failed` | true | `POST /session/close-game` failed |

`retry()` re-runs the failed operation while the snapshot/connection allows;
`dismiss_error()` goes back to the screen derived from the current snapshot.

## Flow

The flow owns where we are; the page owns focus, dialogs, animation and every
text. Effects are API calls, games/details fetches and window intents.

- Startup/restart: `loading` until the first fresh snapshot, then `profiles`,
  `games`, `opening_game`, `playing` or `closing_game` derived from the
  snapshot (menu is never restored; a running game shows `playing`).
- Pick: `profiles` → `opening_profile` → `games`. A fresh snapshot with an
  active profile goes directly to `games`; a failed pick shows `error`. The
  launcher never waits for the source to prepare; games appear at once.
- Launch: `games` → `opening_game` → `playing` (snapshot `opening`/`running`).
  Opening and closing `stage`/`progress` are passed through from the last
  snapshot unchanged (stages may repeat or go backwards); the page owns all
  copy and uses `game.client` as data. The screen follows ocd and player
  actions only, never windows: `running` is always `playing` (or `menu` when
  opened); there is no GameWindow-driven return to `opening_game`. The page ignores A/B on `opening_game` during the
  first 2.5 s and defaults focus to «Ver qué está pasando», so the flow's
  `cancel_opening()` only arrives from a deliberate choice after that; a Steam
  `Install=1` helper never marks the game running or ended. On `playing` the launcher shows the waiting view
  whenever it is in front without an eligible game window; `show_source()`
  emits `WindowIntent::ShowSource`, `open_menu()` opens the menu like the chord.
  `cancel_opening()` is valid only while ocd's game is `opening`: the flow
  ignores it once the game is running (and before the launch result it
  remembers the cancel and sends `close-game` only after the launch result, so
  racing cancels end in `games` without a stuck waiting screen; after launch
  was accepted it sends `close-game` at once).
- Menu over a running game: SELECT+START or `menu` toggles `playing` ↔
  `menu`; `resume_game()` returns to `playing` and asks the window policy to
  refocus the game's window. `close_game()` goes `menu` → `closing_game` →
  `games`. `leave_profile()` from `menu` closes the game first, then releases
  the profile (`closing_profile`), then `profiles` (L63). From `games`
  `leave_profile()` releases directly.
- Game end/close: a `running` -> `closing` reported by ocd without a player
  request shows `closing_game` (never games, error or waiting) with the launcher
  seen and owning the pad; ended then returns to `games` with the existing
  games list, so the page keeps the same selected game. Player close and
  cancelling an opening pass through the same closing screen; no launch, pick
  or cancel action fits while closing, and a profile change requested from the
  menu still releases after the game ends. Ended events (`exited`, `closed`,
  `failed`) and snapshots without a game exit
  `playing`/`menu`/`opening_game`/`closing_game` and bring the launcher to the
  front (`WindowIntent::GameEnded`), including over windows the source leaves
  open. `failed` while opening, playing or closing without a player close
  request shows `game_failed` (even when the failed opening closed the
  client first, or the snapshot without the game arrives before/after the
  ended event, or a reconnect falls in between); `failed` during a requested
  close or cancel is just closed, and a natural exit never errors. Menu,
  Error and closing screens always keep the launcher in front from the action
  that enters them (`WindowIntent::MenuOpened` too), even while ocd still
  reports the game running.
- External changes: a profile released or switched by the admin socket is
  reconciled from the next snapshot; profile changes reload the games list.
- Reconnect: connection lost marks `connection: reconnecting`, invalidates
  in-flight results, moves waiting screens to `loading`; a fresh snapshot
  rebuilds state, clears errors, refetches games and details, clears the
  image cache. Duplicate/late API results and duplicate ended events are
  ignored by request token and game identity.
- Details load lazily in list order with priority for the first 5 games
  (`FOCUS_NEIGHBOURHOOD`) and at most 4 concurrent requests; the first 5
  games' `cover` and `wide` images are prefetched in the background. A
  failing detail leaves the game name-only; a failing image never changes the
  screen.

## Slot wire contract (isolated in `wire.rs`)

- HTTP/1.1 + JSON over the Unix socket; WebSocket `GET /events` (1024-byte
  server messages; this client bounds frames/messages at 64 KiB).
- Slot snapshot: `{ready, console_name, profiles, session}`; session carries
  `state`, optional `profile` and optional `game`.
- T6b2 game state plus T11 additive fields: `session.game = {source, id,
  name?, state: "opening"|"running"|"closing", stage?, progress?, attention?}`.
  `stage` is one of the nine T11 names above (unknown = absent); `progress` is
  an integer 0-100 only with a stage (out of range/wrong type = absent, the
  snapshot still parses); old servers without them parse as absent. Ended
  event with `source`, `id`, `reason: "exited"|"closed"|"failed"`. The parser accepts type `game_ended`
  (and any `game_*end*`/`game_*exit*` event carrying the same fields); other
  unknown event types are ignored. `POST /session/close-game` is sent with an
  empty JSON object; launching while a game is open maps `409 game_running`.
  The close request waits 100 s (above ocd's 90 s close-game limit) and
  profile pick/release wait 130 s (above ocd's profile release/change limit),
  while events keep updating the closing screen and a dropped connection still
  fails promptly.
- `GET /games`, `GET /games/{source}/{id}` (description/genres/developer/
  images presence only; the server's image URLs are never followed),
  `GET /games/{source}/{id}/images/{cover|wide|logo}` with ETag/If-None-Match.
- Paths and event names live in one module; a late T6b2 naming change touches
  `wire.rs` only.
- Untrusted text: console/profile/game names are control-character-stripped
  and truncated by bytes on UTF-8 boundaries; ids/sources are length-bounded
  and rejected if oversized/control; HTTP headers ≤16 KiB, JSON body ≤4 MiB,
  images ≤10 MiB, games ≤1000, profiles ≤128, genres ≤16×64 bytes,
  description ≤2000 bytes, developer ≤256 bytes.

## Pad

- Real backend scans `/dev/input/event*`, opens only character devices with
  gamepad button bits (`0x120..0x13f`), tolerates `EACCES` by retrying on the
  next 100 ms scan, discovers hot-plugged pads and removes devices on
  `ENODEV`/gone. `/dev/input` is never touched by tests; `PadBackend` is faked.
- Standard Xbox layout from spike 05: D-pad `ABS_HAT0X/Y`, left stick
  `ABS_X/Y` with dead zone 12000 (of ±32768; dominant axis on diagonal),
  A=accept, B=back, LB=prev, RB=next, SELECT+START=menu. SELECT+START fires
  only once while both stay held and re-arms only after both are released.
- Initial repeat delay 400 ms, repeat interval 120 ms, for D-pad, left stick,
  LB and RB. Buttons pressed before the launcher came to the front are
  suppressed until released/neutral; no action is taken on that stale press.
- Input reaches the page only while the launcher is in front; the menu chord
  also reaches the flow while a game is in front.
- `EVIOCGRAB` is applied to every event node whenever the launcher is in front
  (also with no game open and with a source left behind), released when it
  gives way (source answer, source view or game window), on pad disappearance
  and on shutdown; a crash closes the fds and the kernel releases the grab.
  A pad that appears while the launcher is in front is scanned, grabbed before
  its events are read, and starts with no held keys.
- Hand-off without stuck keys: the kernel delivers grabbed events only to the
  grab client and does not synthesize releases for other readers. The hub
  therefore waits until every button and axis is neutral before taking the
  grab (so a key the game saw pressed is released before the grab starts) and
  before releasing it (so a key pressed during the grab is released before the
  game reads again). Inputs are not forwarded to the launcher while it is in
  front but still waiting for neutral, and are not forwarded to the page while
  behind. The image broker exposes only event nodes; hidraw is never mounted
  into the console (L86), so Steam and games use the event node and rumble
  through evdev. Real kernel exclusivity and key transition behaviour are
  checked in T6e.
- `pad.connected` is true while at least one pad is open.

## Windows

- `WindowPolicy` is pure. Only the first toplevel whose exact app_id is
  `open-console-launcher` is ours; a later window claiming the same app_id is
  an ordinary window, and every other toplevel is a game/source window
  regardless of its class or steam-like name. `SOURCE_CLIENT_WINDOWS` names each
  source's own client window (`steam` -> `steam`); those client windows are
  never taken for the game, also when they belong to the current game's own
  source: resume, playing eligibility, launcher-restart adoption and focus
  behind the menu prefer the game's window (the one that was front before the
  menu if still open, else the newest non-client window). A client window is
  chosen only as a fallback when there is no other candidate and through the
  existing exceptions: attention, `ShowSource`/«Ver qué está pasando», and
  resume when it is the only window left (L89-L90). While `Opening`, the
  source client window still keeps the seat focus as before.
- Being seen and focus are separate (Z1/Z2). One front rule in
  `WindowPolicy::emit_sync`: the launcher is *seen* on every screen except (a)
  `Playing` with an eligible game window and (b) the source shown by request or
  because it needs an answer (`attention`). It is always on top (labwc rule)
  and gives way by hiding (`HideLauncher`) and comes back by showing
  (`ShowLauncher`); it never activates itself over a window. Whenever a source
  or game window exists it keeps the seat focus, also while the launcher is on
  top; if the launcher gets focus by being mapped, the policy emits
  `Activate(window)` at once. With several windows focus goes to the newest
  eligible game window, else the newest source window (behind the menu it goes
  to the game window that was front before the menu while it is still open,
  else the newest non-client window). The pad follows what is seen, never the
  focus. Eligible windows appeared after the game was known to run, or were
  explicitly chosen through resume/see, and stay chosen until that window
  closes or the launcher is brought back. A window present before is never
  brought forward by itself except through the source exception, including
  when the first snapshot after Launch already says running. Error, Menu and
  closing screens keep the launcher seen on top from the moment the action is
  taken while windows behind keep focus. `Start` keeps the restart behaviour
  during a running game: existing game windows keep focus and the launcher
  stays hidden, while a source client window is never adopted as the game.
  `ResumeGame` chooses the newest non-client game window that mapped after the
  menu opened, otherwise the game window that was front before the menu
  (captured before the screen change clears eligible windows), otherwise the
  newest remaining non-client window, else a sole client fallback (L89-L90),
  and always asks to activate/unminimize it even if the policy believes it is
  already active;
  `ShowSource` shows the preferred window (hiding the launcher and keeping a
  previous chord dismissal for when it closes); `MenuOpened`, `GameEnded`,
  `LauncherFront` and launcher-owned screens clear chosen windows and show the
  launcher. `LauncherFront` dismisses attention until it changes or a new
  opening starts (entering `opening_game` clears the dismissal, so a prompt
  dismissed in one opening cannot hide a retry's prompt).
- Minimized state is tracked from the toplevel `state` events and activation
  always requests `unset_minimized` before `activate` in `wayland.rs`, so a
  Wine fullscreen game that minimized itself on focus loss is restored even
  when the policy's active id already equals the wanted window. While the menu
  is open, focus activations of the game window are bounded
  (`MENU_FOCUS_BUDGET = 3`): if a game keeps minimizing itself after those
  attempts, the policy stops chasing it until the player resumes, while the
  menu stays seen and keeps the pad; an explicit resume resets the bound and
  sends a fresh activate/unminimize.
- Runtime wires the flow and policy together in one update per flow event, so
  the screen never follows windows and the policy recomputes one target from
  the new screen plus the event's intents. `WindowSettings { enabled, wayland }`
  lets tests enable the policy with injected `WindowEvent`s and no real
  display (`Launcher::window_event`). With window control unavailable a
  running game is still `playing` (waiting view, menu reachable).
- `wayland.rs` only relays `zwlr_foreign_toplevel_manager_v1` v3
  (`app_id`, `state`, `done`, `closed`), tracks the `minimized` and `activated`
  state flags, and on activation requests calls `unset_minimized` then
  `activate(seat)` (the ordered `activation_plan` is unit-tested). The protocol
  thread uses a self-pipe so activation requests do not wait for the next
  event. A hidden window is enumerated before `Start`, making restarts safe.
- Headless labwc/compositor behavior is not tested here (no Wayland display
  connection in tests); T6d proves the real window and focus path.

## Debug binary

`cargo run -p oc-launcher --bin oc-launcher-debug -- [--socket PATH] [--locale es] [--pad] [--window]`

Prints one JSON state per line on stdout (starting with the initial state) and
reads stdin lines: JSON actions (`{"action":"pick_profile","id":"a"}`), image
requests (`{"image":"oc-image://..."}` → `image_result` line) or shorthand
`pick_profile a`, `launch <key>`, `leave_profile`, etc. Pad and window are
off unless `--pad`/`--window` are passed so running it outside a slot never
touches real input devices or the desktop display. Stdin EOF exits after a
short idle grace.

## Dependencies

| Dependency | Why |
| --- | --- |
| `serde`, `serde_json` | Typed page state and JSON wire parsing |
| `tokio` | Same async runtime as `ocd`; Unix sockets, timers, channels, blocking threads |
| `tokio-tungstenite`, `futures-util` | WebSocket client over the Unix socket with bounded frames |
| `libc` | evdev ioctls (`EVIOCGBIT`, `EVIOCGRAB`), `poll` and raw read/open |
| `wayland-client`, `wayland-protocols-wlr` | Requested Wayland client stack for `wlr-foreign-toplevel-management` |

## Verification limits

- Covered in this crate's tests: pure flow table + randomized invariants,
  pad decoding/policy/grab with recorded structs and fakes, window policy,
  fake slot server (HTTP, WebSocket, restart, slow, malformed, oversized,
  ETag/304, concurrency, image bounds), runtime flow/reconnect/pad-during-
  slow-HTTP and debug binary.
- Only a real slot, compositor and pad can prove: `EVIOCGRAB` kernel
  exclusivity, real evdev hotplug/permissions, labwc focus/activation and the
  launcher window materialization (T6d), real Steam/T6b2 game states and
  Moonlight SELECT+START (T6e).
