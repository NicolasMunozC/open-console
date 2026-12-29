# Desktop app

The desktop admin app: a Tauri 2 shell (`desktop/shell`) around a Svelte 5
page (`desktop/page`). It talks to `ocd` only over the admin Unix socket
`$XDG_RUNTIME_DIR/open-console/ocd.sock` and the WebSocket `/events`; it never
opens TCP and never connects to a console slot socket. The current page has the
consoles view (T3/T4: power, create console, firewall, devices and PIN
pairing), the profiles and saves view (T5), the manual non-Steam games view
(T7) and the doctor view (T8) inside the scaffold from T2:
admin client, bridge, connection state, event invalidation and tests.

## Layout

```text
desktop/
  page/                 Svelte 5 + Vite page (same versions/build as launcher/page)
    src/bridge.js       single bridge entry point (interface)
    src/bridge.tauri.js real Tauri 2 events/commands adapter
    src/bridge.fake.js  in-memory fake bridge for browser development and tests
    src/store.js        JSDoc-typed store: connection state + event invalidation
    src/App.svelte      frame: header, daemon state, section list + confirm dialog host
    src/views/          section views (ConsolesView for T3, ProfilesView for T5,
                        GamesView for T7, DoctorView for T8)
    src/components/     ConsoleCard, CreateConsoleForm, FirewallPanel, DeviceSection,
                        PairingPanel, ProfileCard, ProfileSaves, NewProfileForm,
                        GameCard, GameForm, GameTestPanel,
                        DoctorResult, DoctorCheckCard, SectionHost and ConfirmDialog
    src/lib/            plain .js text/state/focus/inert helpers (incl. profiles.js,
                        pairing.js, consoleAdmin.js, games.js, doctor.js and clipboard.js)
    src/styles.css      shared admin UI tokens and common component styles
    tests/              Vitest (jsdom) store, bridge, app, view and build checks
  shell/                Tauri 2 host, own Cargo workspace and Cargo.lock
    admin/              oc-admin library crate (HTTP/1.1 JSON + WebSocket client)
    src/main.rs         Tauri commands/events and locked-down window
    src/single_instance.rs  advisory lock + private show-request socket (no Tauri)
    icons/              app icon used by the menu entry (and the placeholder icon.png)
    capabilities/       minimal permissions (listen/unlisten only)
    tauri.conf.json     strict CSP, no remote content, GTK app id matching the menu entry
  README.md
packaging/
  systemd/open-console-desktop.service  user unit: starts with the graphical session
  applications/io.github.nicolasmunozc.open-console.desktop  menu entry
```

`desktop/shell` is its own Cargo workspace (like `launcher/shell`) so the root
workspace checks need no WebKitGTK. `oc-admin` is a workspace member; its tests
need no WebKitGTK either.

## Admin client (`desktop/shell/admin`)

`oc-admin` resolves `$XDG_RUNTIME_DIR/open-console/ocd.sock` only (no `/tmp`,
no TCP, no slot socket) and exposes:

- typed operations on an allow-list (`status`, consoles, start/stop/recheck,
  profiles and saves, pairing/devices, games, config additions/removals); the
  page supplies an operation object, never a path or HTTP method, and unknown
  operations or fields are refused before any socket connection;
- timeouts on every request (short for reads/ordinary calls, the long timeout
  for `launch`, `recheck`, lifecycle, close-game and pairing operations so it
  covers the daemon's own bounds up to 115 s). `import_saves` has no client
  deadline because the daemon has none: a copy may run for minutes, and a dead
  daemon is still noticed at once when its Unix socket closes (EOF or reset),
  while connecting and writing keep their short bound. Every request has a
  deadline on WebSocket connect and first frame, and keepalive ping/pong on the
  event stream;
- request bodies over the daemon's `65536`-byte limit are refused before
  connecting with the same `413`/`body_too_large` code and message;
- chunked HTTP decoding uses checked arithmetic and returns typed errors
  (success, trailers, incomplete and oversized chunks are covered by tests);
- `AdminError` that preserves the daemon's error `code` and `message` (and HTTP
  `status`), plus typed stopped/timeout/transport/malformed/too-large errors.
  Pairing PINs never appear in errors, logs or `Debug` output: `Debug` on both
  `AdminOperation` and `RequestSpec` redacts the PIN, including inside wrapped
  bodies;
- `AdminFeed` with connection states `connecting`, `ready`, `rebuilding`,
  `stopped`, bounded exponential reconnect backoff (250 ms doubling to 30 s by
  default; it grows across immediate drops and bad first frames and resets only
  after a valid snapshot plus 1 s of stable stream), and a synthetic
  `{"type":"resync","reason":"reconnected"}` event before the first event after
  a reconnect so the page marks everything stale and refetches. One
  unparseable or oversized frame after the snapshot is skipped with a synthetic
  resync on the same stream instead of reconnecting; an oversized initial
  snapshot falls back to an HTTP status read plus resync. The parse cap is
  4 MiB (matching the HTTP JSON answer bound, above any snapshot built from
  daemon bodies bounded at 64 KiB), with an 8 MiB transport allowance;
- while rebuilding, each changed `rebuild_error` text from `GET /status` is
  emitted as a synthetic state event so it reaches the page;
- parsing of admin snapshots/state, library warnings, game, game_ended,
  game_details and unknown additive events; malformed first frames or dropped
  streams reconnect with growing backoff.

The HTTP/1.1-over-Unix-socket request parser and the bounded-backoff WebSocket
feed loop are a deliberately small duplicate of
`crates/oc-launcher/src/client.rs`: that client is bound to slot socket paths,
slot snapshots and image bodies, and `crates/oc-launcher` is outside this
task's edit surface. Nothing else is copied; dependencies are the same crates
already used in the repository (`serde`, `serde_json`, `tokio`,
`tokio-tungstenite`, `futures-util`).

## Bridge and page store

Tauri commands (page -> host):

- `admin_ready()`: the page is listening; the host replays the current
  connection state and the last snapshot/state event.
- `admin_request({ operation })`: execute one allow-listed admin operation,
  returning JSON or a structured `{ code, message, status? }` error.
- `open_console_firewall({ console })`: validates `1..=8` in Rust and runs the
  installed `/usr/lib/open-console/oc-firewall` helper through `/usr/bin/pkexec`
  with the fixed arguments `open <console>`, no shell and no other page input.
  The daemon stays unprivileged and the app never asks for or handles the
  system password; pkexec shows its own prompt. Failures return `{ code, message }`
  with distinct codes (`firewall_cancelled`, `firewall_no_agent`,
  `firewall_not_authorized`, `firewall_helper_missing`,
  `firewall_unknown_firewall`, `firewall_partial`, `firewall_conflict`,
  `firewall_root_required`, `firewall_failed`, `firewall_not_started`,
  `firewall_timeout`, `firewall_pending`). pkexec runs with `LC_ALL=C`, so
  exit 127 is classified from its stable stderr: "No authentication agent
  found" is `firewall_no_agent`, any other 127 is the neutral
  `firewall_not_authorized`; only a dismissed prompt (126) is
  `firewall_cancelled`. pkexec itself gives the helper a minimal safe
  environment (pkexec(1)). The helper
  output is read with a bounded capture and a generous deadline (5 minutes,
  since the system password prompt can wait). On deadline the call returns at
  once with the outcome reported as unknown; a detached thread reaps the child
  whenever it ends, and a retry while that child is still alive for the same
  console is refused as `firewall_pending` instead of piling up processes. The
  timeout message never claims the process was killed unless that succeeded and
  was reaped. pkexec is invoked with `--disable-internal-agent`, stdin closed
  and its own session/group so it only uses the graphical polkit agent; a
  missing agent maps to a clear Spanish message with the remedy command. This
  reuses the CLI's exact program paths and arguments instead of the installed
  `ocd` binary because the app already has the daemon-validated console number
  and must keep fixed absolute paths and a fake-helper test seam; the CLI's
  extra config-file read and English output are not needed here.
- `run_doctor()`: no arguments from the page. Resolves and validates the
  installed `~/.local/bin/ocd` (regular executable, owned by the user or root,
  not writable by others) and runs it with the single fixed argument `doctor`
  — no shell, no page input, stdin closed, bounded stdout/stderr and time,
  timed-out child killed and reaped, one run at a time. Errors have codes
  `doctor_binary_missing`, `doctor_binary_untrusted`, `doctor_unsupported`,
  `doctor_timeout`, `doctor_busy` and `doctor_failed`. See the Doctor view
  section below.

Events (host -> page):

- `admin:connection`: `"connecting" | "ready" | "rebuilding" | "stopped"`.
- `admin:event`: one `ocd` admin event JSON object, or the synthetic `resync`
  event after a reconnect.

The page bridge (`src/bridge.js`) resolves to `bridge.fake.js` in development
and tests and `bridge.tauri.js` in production builds, as `launcher/page` does.
The fake bridge uses in-memory sample data (two consoles, one running with a
session/game and one stopped; two profiles, Alex free and Bea in use on TV
comedor; sample saves including one already in the profile and on the PC, one
only on the PC, one with no PC data and one local game), mutates consoles on
`start_console` / `stop_console`, profiles on `add_profile` and saves/profile
data on `import_saves`, and supports `?connection=connecting|ready|rebuilding|stopped`
(default: connecting then ready after 250 ms), `?consoles=empty`,
`?profiles=empty`, `?saves=empty`, `?import=slow` (8 s copy),
`?import=drop` (transport error after 1.2 s),
`?import_error=<code>` (for example `game_running_on_pc`,
`legacy_profile_layer`, `insufficient_space`, `saves_already_present`,
`profile_in_use`), `?pairing=several` (two waiting Moonlight requests),
`?pairing=none` (no waiting request), `?pairing=timeout` (PIN submit returns
`pairing_timeout`), `?pairing=has_device` (PIN submit returns
`console_has_device`), `?pairing=expired` (the waiting request disappears on the
next poll and the PIN returns `pairing_request_not_found`) and
`?firewall=cancel|missing|fail` (fake firewall open rejects with
`firewall_cancelled`, `firewall_helper_missing` or `firewall_failed`) and
`?doctor=ok|problems|warnings|skipped|unknown|malformed|huge|exit2|signal|no-output|missing|not-executable|old|timeout|busy|slow`
(plus `?doctor_ms=<n>` for `slow`; the last group rejects with the matching
`doctor_*` error). By
default the fake bridge adds consoles at the first free index with port
`28989 + 100*(n-1)`, gives console 1 one paired device, gives a running empty
console one waiting request (PIN `0000` is rejected with `pin_rejected`, any
other 4-digit PIN pairs and adds the device), and supports
`devices`/`unpair_device`/`unpair_all` plus `openFirewall`. Tests can also
inject connection changes, events and request failures.

`src/store.js` is typed by JSDoc: it tracks the connection state, applies
snapshot/state events, updates `ready`/`rebuild_error` and the `status`
`version`/`discovery` fields, keeps `stale` flags per resource and refetches
after a reconnect (`resync` invalidates everything; `library_warning` refetches
games; `game`/`game_ended` refetch consoles; `game_details` marks that detail
stale). A per-resource generation number makes an invalidation that lands
during an in-flight fetch queue exactly one more fetch, accepts that in-flight
answer while keeping the resource stale (so continuous events cannot starve
it), and discards an older HTTP answer so a newer event snapshot always wins.
Request failures keep the daemon's `code` and `message` per resource in
`state.errors[resource]` (with `state.error` as the latest active error), cleared
by that resource's success or by fresh snapshot data for that resource, and
leave previous data intact. While the connection is ready, a failed refresh is
retried with capped exponential backoff (250 ms doubling to 30 s, one timer per
resource, no overlap); retries stop when the connection is not ready or the
store is disposed. A replayed snapshot while the connection is `stopped` or
`connecting` is ignored and cannot mark the daemon ready or old data fresh;
`main.rs` also clears its replay buffer whenever the connection is not `ready`.
`refreshFresh(resource)` waits for any in-flight fetch and then starts one
that began after the call, so an action answer can keep a confirmed state until
a fetch started after it lands. While the connection is `ready` but the daemon
reports `ready: false`, the store retries `status` at a fixed low rate (5 s)
instead of leaving the page on «Preparando el servicio…» forever. The Tauri
bridge cancels and unlistens a pending `start()` when the last subscriber
leaves, so later subscriptions never duplicate listeners. If
eventing is healthy but `admin_ready` fails, the bridge keeps its listeners and
retries `admin_ready` with capped exponential backoff (250 ms doubling to 30 s,
stopped when the last subscriber leaves); a failure to listen at all is treated
as Tauri absent and is not retried.

## Consoles view (T3)

The page shows the configured consoles as large cards following the owner's
choice `design/desktop-app/02-consolas-primero.html` and the tokens/components
in `design/system.md`, in Spanish, using only what the admin API returns.

- All configured consoles from `GET /consoles`, ordered by index, with name,
  index, port, `running`, session state, profile (resolved through `GET
  /profiles`; the id is shown if it is not known), game (name, state, stage,
  progress, attention) and library/start warnings from the start response.
- Daemon state: `ready` shows the console list and `ocd <version>`; `connecting`,
  `rebuilding` (with `rebuild_error`) and `stopped` show dedicated status cards
  and no stale power controls; the feed reconnects and refetches automatically.
- Warnings from `GET /status`: `rebuild_error`, global/per-console discovery
  reasons and disabled/partial discovery, plus load errors for `status`,
  `profiles` and `consoles` from `state.errors` as alerts.
- Start and stop per console via the allow-listed `start_console` /
  `stop_console` operations. Each console has its own busy state and disables
  its button while working (double clicks send one request), while other
  consoles and the page stay interactive. Start warnings and failures are shown
  on that console's card, including a distinct timeout message for
  `code: "timeout"` and the daemon `code`/`message`; no secrets are displayed or
  logged.
- Stopping a console with a session or game open first asks for confirmation
  naming the profile (resolved name/id) and game when present, explaining that
  the game will be closed; cancel (button or Escape) sends nothing and accept
  sends one stop. A console with no session stops directly. The reusable
  `ConfirmDialog` updates its title/body live from the shared state, closes if
  the confirmed console disappears, stops or no longer has an open session, and
  revalidates before acting so a stale confirmation never sends a stop.
- While a dialog is open the header/navigation and main app area are `inert`
  (the dialog is rendered outside them); async action completions never move
  focus out of the dialog. When an action completes, focus returns to its power
  button only if focus was on that control and was lost (for example because it
  was disabled), never stealing focus from another control.
- A state/`game`/`game_ended`/`resync` event updates or refetches the list; if a
  console disappears while its action is in flight, its card and local feedback
  are dropped without ghost errors when it returns. The store and bridge are
  created once in `App.svelte` and passed to the active section so later views
  can reuse them.
- Empty state when there are no configured consoles, with no create button or
  dead tabs/buttons. `App.svelte` carries a small data-driven section list now
  with `Consolas` and `Perfiles` buttons (`aria-current="page"`, keyboard
  native); views stay mounted and hidden when inactive so other sections and
  running work survive navigation. Creating consoles, pairing, games and doctor
  are T4, T7 and T8.
- Keyboard and mouse accessible: visible `:focus-visible` rings, labelled
  buttons and dialogs (`role="dialog"`, `aria-modal`, focus on cancel, Tab trap
  and focus containment), live regions for daemon state and action
  announcements, `role="alert"` for errors, and `prefers-reduced-motion`
  disables transitions. The layout collapses to one column and wraps the top
  bar in narrow windows.

`POST /consoles/{n}/start` warnings are only available in that response and
are shown until the next action. The T3 external-review advisories (L8) are
fixed here: start/stop answers keep the card consistent with the answer's
`running` and the power button disabled until a consoles fetch started after
the answer lands (and `status`/discovery is refreshed after start/stop); actions
and pairing/unpairing are tied to a per-console instance epoch so a console
removed and re-added with the same number cannot inherit busy state, errors or
results; the stop confirmation is refused and closed while the session is
already starting/stopping; a confirmed stop restores focus to that console's
power control (or the nearest console's power control if it disappeared); and
`status` is polled at a low bounded rate while the daemon says it is not ready.

## Create console, firewall, devices and pairing (T4)

The consoles view implements S1, S2, S3 and S7 without a replace flow:

- **Create console**: `+ Nueva consola` (or `Crear mi primera consola` in the
  empty state) asks only for the name and sends `add_console` (`POST
  /config/consoles`); the daemon chooses the first free index and port, and the
  card shows the created console's index, name and port. Double submits are
  guarded.
- **Firewall**: right after creating a console the card explains before any
  system prompt appears why the password is asked ("Te pedirá la contraseña de
  tu usuario en la ventana del sistema; solo se abren los puertos de esta
  consola. La aplicación nunca pide ni guarda tu contraseña") and offers
  `Abrir el firewall` / `Ahora no`. Opening calls the narrow
  `open_console_firewall` Tauri command described above. If the person skips,
  cancels the pkexec prompt (126), has no authorization agent (127), misses the
  installed helper or the helper fails, the console stays created and the card
  stays in a closed state showing the exact remedy command
  `ocd console firewall <n> open`, the Spanish reason and the error code, with a
  retry button. The page never renders a password field, never receives or logs
  the system password, and the daemon gains no firewall endpoint or privileges.
- **Devices**: `GET /consoles/{n}/devices` is fetched for each running console
  (`devices` operation) and every paired device from the API is listed, with
  `Deshabilitado` when `enabled` is false; consoles that already have several
  devices list them all. A console is only known empty from the answer of a
  `devices` request for that console instance, in this running period and this
  connection, newer than any pairing or unpairing attempt. Anything else is
  shown as unknown (stopped consoles, loading, or a failed refresh) with how to
  find out (turn it on, retry) and never offers pairing or the PIN field;
  devices are refetched on reconnect and after every pairing attempt (success
  or error, including failures whose fields say a device may be paired).
  Consoles with a listed device never offer pairing (S7). Unpairing a device
  asks for confirmation naming the device and console in `ConfirmDialog`
  (`unpair_device`, `DELETE /consoles/{n}/devices/{uuid}`), and multiple devices
  add `Desemparejar todos` (`unpair_all`) with the same confirmation style;
  the confirmation is bound to the connection session, console instance,
  running state and exact listed devices, and closes without sending if any of
  them changes. Failures show Spanish messages for the device list or unpairing
  (never pairing wording) plus the code. Stopped consoles do not query
  Sunshine, explain that they need to be on, and disable unpairing.
- **Pairing**: pairing is offered only on a known-empty running console; a new
  console's guided flow is opening its firewall, turning it on, checking its
  devices and only then offering pairing. The panel explains in short steps
  what to do in Moonlight, names the console (the discovery announced name when
  the API provides it) and the console port for adding the PC by hand when
  discovery does not list it, and only uses data the API gives. Waiting requests
  are polled every 1.5 s only while the panel is open, the consoles section is
  visible, the page is visible and the console is running; polling stops on
  close, switching section, console stop or disconnect and success, and errors
  map to clear Spanish messages (`pin_rejected`, `no_pairing_request`,
  `pairing_request_not_found`, `pairing_timeout`/`timeout`,
  `console_not_running`, `pairing_busy`, `sunshine_*`,
  `pairing_not_confirmed`, etc.). Several waiting requests are listed by device
  name and address and one must be chosen; the PIN submission sends the chosen
  `request` id and the device `name` with the 4-digit PIN and never sends
  `replace`. The PIN field is numeric (`inputmode="numeric"`), keeps leading
  zeros and pasted digits, and lives only in the field: it is cleared after use
  and when the panel closes, never stored, announced or included in errors.
  `console_has_device` (someone paired meanwhile) closes the panel, refreshes
  devices and explains truthfully to unpair first or create a new console; no
  replace UI exists. Additive outcome fields (`confirmed`, `paired`, `replaced`,
  `remaining`, `unverified`) are shown truthfully on success and on errors
  after a PIN was sent, always followed by a devices refresh; a pairing result
  is applied to its console even if another panel was opened meanwhile (other
  panels cannot start while a PIN is submitting). A typed PIN is cleared when
  the selected request changes, an expired request message is not erased just
  because one new request replaces it, and all waiting requests stay listed
  after auto-selection. On success the panel closes, devices are refreshed, the
  card shows the device and a notice says the console is ready, with no dead
  ends. Create errors use Spanish titles/bodies with the daemon message only as
  a labelled detail; a timeout or lost connection says the outcome is unknown
  and refetches consoles. Exit 3 firewall suggestions from the helper are shown
  as readable text; only the helper's own output appears under the helper-detail
  label, never the app's synthesized English messages. While a PIN is
  submitting the submitting state stays visible even if the next poll drops
  that request, and a pairing error that closes the panel because a device is
  now listed is shown on the card. The firewall open notice is only for
  first-time setup of a console created in this session: once a device has
  been listed or pairing succeeded for that console instance the notice is
  gone for good (remembered in the instance state, surviving later stops and
  unknown/empty refreshes), and while the device list is unknown it never
  claims pairing is missing.

## Profiles and saves view (T5)

`Perfiles` lists every profile from the shared store with its use state, naming
the console when `GET /profiles` reports one (`En uso en <console>`, `Libre`,
conflict/unknown and the importing reservation). The empty state says there are
no profiles yet and offers the create form; the list refreshes after creating.

Creating a profile asks for the visible name, the id (derived from the name
until edited) and the home folder, and sends `add_profile` (`POST
/config/profiles`). The home must be an existing directory typed by the person:
the current daemon validates and registers it in place and neither creates a
directory nor exposes a default profile-home base or the `$HOME` path, so this
view does not invent a "new default home" nor add a file-picker dependency; a
daemon API change would be needed to offer that option. The submit button and
`+ Nuevo perfil` are disabled and guarded against double clicks while the request
runs;
an invalid profile id refused by the shell (`invalid_operation`) is shown next
to the id field with the daemon's profile-id rule (never a `game id` message),
the daemon's `invalid_config` validation errors are translated to Spanish and
shown next to the name, id or home field (the home field covers not existing,
not a directory, relative, overlapping or duplicated homes, and a duplicate id
gets its own field error), with the code (`Código: invalid_config`) and the
daemon message as detail; `config_in_use` and unknown failures stay on the form
with a message valid for their causes, the daemon message as detail and the
code. If the connection drops while creating, the form says the result is
unknown, does not claim the profile was or was not created, and the profile
list is refetched (immediately if still connected, otherwise on reconnect).

Opening a profile fetches `GET /profiles/{id}/saves` (`profile_saves`) and
shows each game's name, source, whether it is in the profile (with its size when
present) and whether the PC has data to import (`pc_has_data`; local games
always report `false` and let the person type the explicit PC prefix folder
required by `from`). Empty and load-error states are separate:
`legacy_profile_layer`, `invalid_saves_path` and `profile_not_found` have
Spanish explanations with the daemon message as detail and the code, and other
failures fall back to the daemon message and code. A profile held by a console
(or reserved by another import, in conflict or with unknown state) shows that
importing is unavailable until it is released and disables the import controls
with that reason visible; when an event reports the profile free they are
re-enabled. Game rows show the names returned by the API; for a game with
profile data but no installed manifest that name contains the identifier
(`Steam app <appid>` or `Local game <id>`). Identifiers are only sent in
requests and are never logged.

Importing one game shows what is copied from where to where (PC Steam Proton
prefix to the profile, or the typed PC folder for a local game; the PC copy is
never changed). When the game already exists in the profile, `ConfirmDialog`
asks for confirmation naming the exact profile and game, saying the save will
be replaced and the previous copy is kept as a backup and never deleted. The
confirmation is bound to the facts it showed (profile instance, source, game id
and name, `in_profile`, `pc_has_data`, the explicit `from` path and the
connection session): if the connection leaves ready or a refetch changes any of
them, the dialog closes and nothing is sent; `replace: true` only leaves from a
live confirmation for that exact profile and game. Cancel/Escape sends nothing,
and retrying after a failure always asks again instead of sending
`replace: true` automatically.
`import_saves` has no client deadline: each profile has its own busy state with
no fake progress bar or percentage, shows elapsed time (updated every second)
and says the copy can take several minutes; double clicks and a second import
of the same profile are guarded locally as well as by the daemon reservation,
while other profiles, sections and consoles stay usable. The view stays mounted
across section switches, so a running import and its elapsed time survive
switching to `Consolas` and back.

Completed imports show the returned file/symlink/byte counts, any skipped
entries (`path` + `kind`) and the backup location when the API returns one. A
lost connection (`daemon_stopped`, `transport`, `malformed`, `host_unavailable`,
`timeout`) marks the result as unknown without claiming success, failure, that
the copy had started or that the list was already refreshed: it says the
request or its answer may not have reached the daemon and that the profile's
saves are refetched when the connection returns. Error codes
`saves_already_present`, `game_running_on_pc`, `legacy_profile_layer`,
`insufficient_space`, `profile_in_use` / `profile_may_be_in_use`,
`saves_not_found`, `profile_not_found`, `game_not_found`, `invalid_saves_path`,
`bad_request`, `invalid_game_id`, `invalid_game_source`, `daemon_not_ready` and
`io_error` get Spanish messages that state only what the code proves, with the
daemon message as `Detalle:` and `Código: <code>`; `invalid_saves_path` lists
the valid path rules instead of blaming the profile or telling everyone to
create a new one, `saves_not_found` distinguishes an explicit `from` folder
from a Steam prefix, and `insufficient_space` points at the daemon data folder
disk (the copy destination), not the profile folder. Other codes show the
daemon message as detail and the code. If a profile disappears (event snapshot)
its selection/saves/import feedback is dropped without ghost errors, and its
in-flight answer is ignored; if the same id is re-created while an old import
is still in flight, the new profile can start its own import and the old answer
never clears or overwrites it.

To reach each state with the fake bridge in the browser: default data shows the
existing replace confirmation on `LEGO Worlds`, a direct import on `Hollow
Knight`, no PC data on `Sin Datos` and a local explicit-folder import on
`Example local game`; `?profiles=empty` and `?saves=empty` show the empty
states; `?import=slow` keeps a copy busy long enough to see elapsed time and
switch to `Consolas`; `?import=drop` shows the unknown result after a dropped
connection; `?import_error=<code>` shows each mapped error (for example
`game_running_on_pc`, `legacy_profile_layer`, `insufficient_space`,
`saves_already_present`, `profile_in_use` or any unknown code for the fallback).

## Manual non-Steam games view (T7)

`Juegos` is registered in `App.svelte`'s `SECTIONS` between `Perfiles` and
`Doctor`, following the games screen of
`design/desktop-app/02-consolas-primero.html`. It shows only local games from
the shared store's `GET /games` (`source: "local"`): Steam games are not listed
and one line says they appear by themselves on the consoles.

- **Groups**: pending (detected or confirmed but not tested), unavailable with
  its reason, and ready. Only ready cards say the consoles can open them;
  pending and unavailable cards say the consoles do not list them yet. The
  generated/local entries carry `dir`, `exe`, `proton`, `reason`, `detected`
  and (detected only) `launch_options`/`args` from the admin API.
- **Rescan**: `Buscar juegos` sends the allow-listed `rescan_games`
  (`POST /games/rescan`), guards double clicks, shows the Spanish error for
  `library_unavailable`/`daemon_not_ready`/connection failures and refreshes
  the shared games list from the store afterwards.
- **Confirm detected**: the form is prefilled with name, folder, executable,
  Proton and arguments, all editable. Arguments are edited one per line/row
  and each line is sent verbatim (spaces survive; blank lines are ignored).
  When the daemon could not turn `launch_options` into `args` (`%command%`,
  environment assignments, unbalanced quotes…), the complete
  `launch_options` string and its reason are shown next to the empty
  arguments field. The form always sends `from: <detected-id>` (the detected
  entry's original id) so linking is explicit. Confirming stores the game as
  `pending`; `linked_shortcut`, `hint` and `link_hint` in the answer are
  handled: the hint names other detected shortcuts in the same folder and
  offers a `Vincular con <name>` button that confirms the same data with
  `from: <shortcut-id>` after checking the live entry/connection facts.
- **Add by hand**: `+ Añadir a mano` uses the same form and sends the
  allow-listed `add_game` (`POST /config/games`, no `from`), which adds a
  `ready` game at once as documented in `docs/API.md`; the form says so before
  submitting. The id is derived from the name until edited.
- **Edit confirmed**: `Editar datos` / `Editar datos y volver a probar` uses
  `confirm_game` without `from`; the form warns before saving that the game
  will go back to pending and consoles will stop seeing it until it is tested
  again. The API does not return configured games' arguments in `GET /games`:
  the form shows a truthful notice that arguments are not returned and must
  be typed again (empty means no arguments) instead of silently dropping them.
  Note: `docs/API.md` currently refuses confirm over an existing `ready` game
  with `invalid_config` (`game '<id>' already exists`); that daemon answer is
  shown beside the form with its real code and message (API gap reported to
  the parent).
- **Field errors**: `invalid_config`/`invalid_operation`/`invalid_game_id`
  messages from the daemon are mapped to the folder, executable, name, id,
  arguments or Proton field, showing the daemon's real message as
  `Detalle:` and `Código: <code>`. `config_in_use`, `config_write_failed`,
  `game_not_found`, `daemon_not_ready` and unknown failures stay on the form
  with Spanish titles that assert only what the code proves; a connection loss
  says the outcome is unknown and refetches games.
- **One-time test**: only confirmed pending games offer `Probar una vez`. The
  panel explains that it will open the game once on the chosen console, that a
  device with Moonlight should be watching it, and that it is refused while a
  game is open or the profile is in use. Console and profile selects list only
  valid choices; every invalid option is disabled with its reason (console
  off/stopping/not free; profile in use on another console, conflict, unknown,
  importing, or the console already using another profile). Choices come from
  the live store (`GET /consoles`, `GET /profiles` and events).
  `POST /consoles/{n}/games/{id}/test` is sent with `{profile}` and the long
  timeout class; double clicks guard. States: starting (never claims success),
  opened (`¿Funcionó?` with `Sí, funciona` / `No` and an optional failure
  reason), failed with the mapped Spanish reason/code, refused result with
  `Probar de nuevo`, and outcome unknown when the connection leaves ready,
  the daemon resyncs/restarts or the answer is a connection loss — never
  claimed as success. `Sí, funciona` sends `test_game_result` `worked:true`
  only after an explicit click and only for the attempt just seen (token,
  connection session, resync sequence and game fingerprint bound); only then
  is the game ready. `No` sends `worked:false` (with the optional reason) and
  keeps it pending with the daemon's reason. The console state shown under
  the attempt comes from events/store consoles, not invented; switching
  sections or collapsing the card keeps the attempt because the view stays
  mounted and attempt state lives in the view keyed by id (null-prototype
  maps/`Map`, never plain-object indexing with outside ids). A test launched
  outside the app (CLI) is shown only when the API reports it (a pending
  game observed open on a console, or an additive `test_launched` flag), never
  invented.
- **Edit and removal live facts**: `Quitar de la lista` opens `ConfirmDialog`
  explaining that only the configuration is removed and game files and saves
  are not deleted (and that a mounted game on a running console is refused
  until the console stops, and a shortcut would reappear as detected). Its
  validity is bound to the exact entry fingerprint, connection and connection
  session: any change or disappear, or leaving ready, closes it and sends
  nothing; accepting double-checks and guards double clicks. If an entry
  changes or disappears while its form is open, a changed entry blocks saving
  with a notice and a disappeared entry closes the form/card without sending
  a stale request.
- **Error codes**: `library_unavailable`, `daemon_not_ready`, `invalid_config`,
  `invalid_operation`, `invalid_game_id`, `config_in_use`,
  `config_write_failed`, `game_not_found`, `game_not_pending`,
  `game_not_ready`, `game_not_available`, `test_in_progress`,
  `test_not_started`, `game_running`, `console_not_running`,
  `console_not_found`, `console_busy`, `console_has_session`,
  `profile_in_use`, `profile_may_be_in_use`, `profile_not_mounted`,
  `profile_home_missing`, `profile_not_found`, `bad_request` and connection
  losses each have a Spanish message in `lib/games.js` asserting only what is
  known, with the daemon message as `Detalle:` and `Código: <code>`.
  `games_changed` events invalidate and refetch only `games`.

The fake bridge includes local games covering every demo state: a detected
entry with plain arguments, a detected entry with `%command%` (full launch
options and reason, no args), an unavailable entry with reason, a ready
hand-added entry, and an emulator with two detected games sharing executable
and folder but with different ROM arguments. New allow-listed operations
`rescan_games`, `confirm_game`, `add_game`, `remove_game`, `test_game` and
`test_game_result` mutate the fake list, emit `games_changed`/`game`/
`game_ended` events and update consoles for test launches. Query options:
`?games=empty`, `?test=ok|fail|unknown` (test launch; `fail` rejects with
`game_not_available`, `unknown` with `transport`), `?test_ms=<n>` (delay to
see the starting state) and `?test_result=refused|unknown` (test-result
answer). `add_profile` without `home` gets a default fake home and an empty
home is rejected.

## Doctor view (T8)

`Doctor` is registered in `App.svelte`'s `SECTIONS` with `Consolas` and
`Perfiles` and follows the doctor screen of
`design/desktop-app/02-consolas-primero.html`. It is read-only and keeps T14's
contract: it never asks for a password, never changes the host and never
executes any command shown in the result.

- **Reachable in every connection state**: the tabs are always present, and
  the connecting, rebuilding and stopped screens keep their full-screen state
  for the other sections but offer `Ir al doctor`. Switching to the doctor
  works with the daemon stopped or not ready, and switching section during a
  run does not cancel it (the view stays mounted and keeps its last result).
- **Binary rule**: the Tauri command resolves `$HOME/.local/bin/ocd` — the same
  path the installed user unit runs (`ExecStart=%h/.local/bin/ocd serve` in
  `packaging/systemd/ocd.service`). Before spawning it validates that the path
  is a regular file, has an execute bit, is owned by the current user or root,
  and is not writable by other users; symlinks are followed and the target must
  satisfy the same rule. Missing or untrusted binaries return a clear Spanish
  answer (`doctor_binary_missing`, `doctor_binary_untrusted`).
- **Invocation**: fixed argument `doctor`, no shell, no arguments from the
  page, stdin closed, deterministic `PATH` matching the unit, stdout capped at
  128 KiB and stderr at 16 KiB (the readers keep draining so a huge output
  cannot deadlock). The whole run has a 60 s deadline; on timeout the child is
  killed (SIGKILL, so a child ignoring SIGTERM stops) and reaped, and a child
  that leaves the pipe open also ends in `doctor_timeout` instead of hanging
  the app. Only one run is allowed at a time (`doctor_busy`), and the page also
  disables the button while running. An older `ocd` without `doctor` (exit 2
  with the unknown-command/usage text) returns `doctor_unsupported` with a
  clear "update ocd" answer.
- **Result**: exit `0` or `1` with at least one parseable tab-separated line is
  a normal result. The page parses `<status>\t<id>\t<found>[\t<fix>]`,
  maps the 20 stable check ids to Spanish titles and shows unknown ids with
  their raw name. Problems (`fail`) come first, then warnings (`warn`), skipped
  (`skip`) and `ok`; each card shows the found text and the fix/check command
  exactly as `ocd` printed them (English, clearly labelled as coming from ocd).
  Unknown statuses, wrong field counts and lines without tabs are shown
  verbatim under `Líneas sin reconocer`, never dropped and never turned into
  `ok`. The summary says all well or how many problems/warnings/skips there
  are and never claims all is well when unrecognised lines exist.
- **Commands and time**: every fix/check text is shown as selectable text with
  a `Copiar comando` button (clipboard API with a textarea selection fallback);
  the app only copies the text and never runs it. The result says
  `Última revisión: HH:MM:SS` and offers `Volver a revisar`. The running state
  only says `Revisando el PC…` with no fake progress bar or percentage.
- **Other failures**: a signal, any exit other than 0/1, a timeout/error from
  the host, or exit 0/1 with no parseable line is shown as a failure with its
  truthful cause and bounded stderr/stdout text; nothing is presented as a
  completed diagnosis.
- **Fake bridge**: `?doctor=ok|problems|warnings|skipped|unknown|malformed|huge|exit2|signal|no-output|missing|not-executable|old|timeout|busy|slow`
  (and `?doctor_ms=<n>`) lets the page be reviewed in the browser without
  touching the installed `ocd`. `?connection=stopped&doctor=problems` shows the
  doctor from the stopped screen.

The firewall notice on a newly created console now also follows what is left:
it says both missing steps while the console is off and unpaired, only
`emparejar el dispositivo` once it is on, only `encender la consola` if it is
off but already paired, and disappears when the console is on and paired.

## Starts with the PC (T9, S5)

The release build is installed as `~/.local/bin/open-console-desktop` and
started by `packaging/systemd/open-console-desktop.service`, tied to
`graphical-session.target` (`After=`, `PartOf=`, `WantedBy=`). It `Wants=` and
is ordered `After=` `ocd.service`, so the daemon (the network service) comes up
with the app (S5); stopping or closing the app never stops `ocd` or a console.
`Restart=on-failure` with a start limit means closing the window exits cleanly
and is not reopened, while a crash is retried up to the limit. The unit has no
sandbox/hardening directives on purpose: in a systemd user manager `Protect*`,
`Private*`, `RestrictNamespaces` and similar options put the service in a user
namespace mapping only the user's uid (setuid `pkexec` cannot become root),
and `RestrictRealtime`, `LockPersonality`/`NoNewPrivileges` imply
`NoNewPrivs=1` (so `pkexec` refuses to run); «Abrir el firewall» needs `pkexec`.
The menu entry is
`packaging/applications/io.github.nicolasmunozc.open-console.desktop`; its id,
`StartupWMClass` and the icon (`desktop/shell/icons/io.github.nicolasmunozc.open-console.svg`)
match the GTK app id the shell sets (`io.github.nicolasmunozc.open-console`,
`enableGTKAppId: true` in `tauri.conf.json`).

One instance: `src/single_instance.rs` takes an advisory lock
(`$XDG_RUNTIME_DIR/open-console/open-console-desktop.lock`) and binds a private
Unix socket (`open-console-desktop.sock`, mode 0600) in the same
`$XDG_RUNTIME_DIR/open-console/` directory `ocd` uses. It creates the directory
with mode 0700 only when missing, never changes an existing directory's
permissions and never touches `ocd`'s files. A second start sends the fixed
`show` request and exits 0; the primary shows, unminimizes and focuses the
window. A stale socket left by a crash is recovered by the next start, garbage
or unknown requests are ignored, and a missing/relative `XDG_RUNTIME_DIR` logs
the reason and starts normally without the socket. Tests use temporary runtime
bases only, never the host's `XDG_RUNTIME_DIR/open-console`.

If the app starts before `ocd` is ready, the page shows the stopped/rebuilding
state (with the doctor button) and the admin feed reconnects by itself; the
`stopped_daemon_reports_stopped_and_recovers_when_socket_appears` test covers
the stopped -> connected transition when the daemon socket appears later.

Release build (page first; the release binary embeds `desktop/page/dist` and
there is no `devUrl`, so it never looks for a dev server):

```sh
cd desktop/page
npm run build
cd ../..
cargo build --release --manifest-path desktop/shell/Cargo.toml --locked
```

Installation, enable, update, rollback/uninstall and the reboot/relogin checks
are in `docs/FIRST-RUN.md` step g.

## Build, run and test

Requirements: Node `^22.12` (or `>=24`), `npm`, Rust, and WebKitGTK 2.54 /
GTK 3 development packages for the Tauri shell (same as `launcher/shell`).
The page tests need none of WebKitGTK.

```sh
# Page tests (Vitest + jsdom), type check and production build
cd desktop/page
npm ci
npm test
npm run check
npm run build

# Admin client tests only: no WebKitGTK needed (own workspace lockfile)
cd ../..
cargo test --manifest-path desktop/shell/admin/Cargo.toml --locked

# Shell checks (formats both members, clippy and tests)
cargo fmt --manifest-path desktop/shell/Cargo.toml --all --check
cargo clippy --manifest-path desktop/shell/Cargo.toml --workspace --all-targets -- -D warnings
cargo test --manifest-path desktop/shell/Cargo.toml --workspace --locked

# Development in a normal browser with the fake bridge (no daemon/socket used)
# Query options: ?connection=connecting|ready|rebuilding|stopped
#                ?consoles=empty (no configured consoles)
#                ?profiles=empty  (no configured profiles)
#                ?saves=empty     (profiles list no saves)
#                ?import=slow     (8 s import, shows busy/elapsed)
#                ?import=drop     (connection drop during import)
#                ?import_error=game_running_on_pc (or another import error code)
#                ?pairing=several|none|timeout|has_device|expired
#                ?firewall=cancel|missing|fail
#                ?doctor=ok|problems|warnings|skipped|unknown|malformed|huge|exit2|signal|no-output|missing|not-executable|old|timeout|busy|slow
#                ?games=empty (no local games)
#                ?test=ok|fail|unknown  ?test_ms=<n>  ?test_result=refused|unknown
#                ?consoles=empty (then create one and see the firewall step)
# For example: http://localhost:5173/?connection=stopped
#              http://localhost:5173/?consoles=empty
#              http://localhost:5173/?profiles=empty
#              http://localhost:5173/?import=slow
cd desktop/page && npm run dev

# Build the page and run the Tauri shell (needs a graphical session; not run
# by the T2 worker on the owner's desktop)
cd desktop/page && npm run build && cd ../..
cargo run --manifest-path desktop/shell/Cargo.toml
```

Tests never touch the real daemon or the host's `XDG_RUNTIME_DIR`: the Rust
tests pass an explicit temporary socket path and use an in-process fake admin
socket, and the page tests use the fake/manual bridges.

## Security notes

- Strict CSP in both `index.html` and `tauri.conf.json`:
  `default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline';
  connect-src ipc: http://ipc.localhost`. No remote content, fonts, images or
  URLs; the production build bundles no fake bridge.
- Minimal capabilities: only `core:event:allow-listen` and
  `core:event:allow-unlisten`; the page capability list stays unchanged. Custom
  commands are allow-listed admin operations plus the narrow firewall command
  that accepts only a validated console number and `run_doctor`, which takes no
  page input at all and runs only the validated `~/.local/bin/ocd` with the
  fixed `doctor` argument (no shell, bounded output/time, one run at a time).
- The window disables devtools and drag-and-drop, denies permission requests,
  blocks navigation outside the local page, new windows and downloads.
- The page never gets a free path, method, program or socket name from the
  host; the admin socket path is resolved in Rust, validated profile/game/device
  identifiers are inserted into fixed routes only, and the firewall command
  uses fixed absolute program paths (`/usr/bin/pkexec`,
  `/usr/lib/open-console/oc-firewall`), fixed arguments and the validated
  console number, with no shell and no environment or command supplied by the
  page. Pairing PINs are redacted from Rust `Debug` output, parse errors and
  logs, and the page never logs or announces them.
