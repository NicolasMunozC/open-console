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
  not writable by others or by its group) and runs it with the fixed arguments
  `doctor --json` — no shell, no page input, stdin closed, bounded
  stdout/stderr and time, timed-out child killed and reaped, one run at a time.
  Errors have codes `doctor_binary_missing`, `doctor_binary_untrusted`,
  `doctor_unsupported`, `doctor_timeout`, `doctor_timeout_output`, `doctor_busy`
  and `doctor_failed`. See the Doctor view section below.
- `run_doctor_action({ action })`: receives only the structured `action` object
  from `ocd doctor --json`; the action id is a key into a fixed Rust allowlist.
  Console numbers are validated 1..8 with no duplicates; CDI actions carry no
  path and the shell maps their ids to the fixed literal outputs
  `/etc/cdi/nvidia.yaml`, `/var/run/cdi/nvidia.yaml` and the matching `.json`
  names. Unknown or malformed actions are refused as `invalid_action` before
  anything runs. Program paths are fixed and absolute in Rust
  (`/usr/bin/pkexec`, `/usr/lib/open-console/oc-firewall`,
  `/usr/bin/systemctl`, `/usr/bin/modprobe`, `/usr/bin/nvidia-ctk`), no shell
  is used, stdin is closed, output is bounded and timeouts stop the process
  group. `firewall_check` runs one `status <n>` per console through pkexec (the
  helper accepts only one console per check) and on a mid-way failure returns
  `partial: {kind:"firewall_status", consoles:[...], not_checked:[...]}` so
  obtained states are kept; `firewall_open` opens all listed consoles in one
  helper call (one password prompt). `service_start` runs
  `systemctl --user start ocd.service` and `service_enable` runs
  `systemctl --user enable --now ocd.service`. Only one doctor action runs at a
  time (`action_busy`); other error codes are `action_cancelled`,
  `action_not_authorized`, `action_no_agent`, `action_not_started`,
  `action_helper_missing`, `action_timeout` and `action_failed`. Results are
  `{"kind":"firewall_status","consoles":[{"console":n,"state":"..."}]}`,
  `{"kind":"firewall_opened","consoles":[...]}` or `{"kind":"done"}`. The
  guard lives in the running host process: it is released when the action
  finishes or times out, and closing the window exits the host so the next run
  starts clean; dropping or reloading the page while a prompt waits leaves the
  host action running until it finishes or times out, after which the guard is
  free (covered by `guard_is_released_when_the_caller_goes_away_while_an_action_waits`).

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
`doctor_*` error), and the doctor actions of T12 are fake too with
`?doctor_action=cancel|wrong|noagent|missingpkexec|missinghelper|timeout|busy|fail|invalid`
(and `?firewall_state=open`). By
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
- Empty state when there are no configured consoles offers `Crear mi primera
  consola` (and the header offers `+ Nueva consola` once a console exists).
  `App.svelte` carries a data-driven section list with `Consolas`, `Perfiles`,
  `Juegos` and `Doctor` (`aria-current="page"`, keyboard native); views stay
  mounted and hidden when inactive so other sections and running work survive
  navigation.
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

## New profile or game on a running console (T11)

- The admin `GET /consoles` and admin state events carry additive
  `restart_required` (`profiles` and `games` id arrays) and `image_outdated` on each console; the card shows an outdated-image notice with «Reiniciar consola» after the person updates/rebuilds the image on the PC; an
  old daemon without the field, or a malformed value, simply shows no notice.
  A stopped console never shows it.
- On a running console with missing profiles or games, the card shows a notice
  `La consola necesita reiniciarse`, names the missing profiles and games
  (resolved through the profiles/games already loaded, id as fallback) and
  offers `Reiniciar consola`. The notice follows console state events, so it
  appears or clears as soon as a profile/game is created or confirmed.
- `Reiniciar consola` runs the existing stop then start operations. With no
  session it runs directly; with a session, profile in use or game open it
  first asks for confirmation naming who/what is open, explaining the game or
  session will close. The confirmation is bound to live facts (connection,
  console instance/name/port, running period, exact session/profile/game and
  busy state) and closes without acting if any changes. If stop fails, nothing
  is started and the card shows the stop/restart error; if stop succeeds but
  start fails, the card clearly says the console stopped and could not be
  turned back on, showing it as off with the power button available; the off
  state is pinned to the consoles revision so a failed/stale refresh does not
  turn it back on. If another client started the console between stop and
  start, `console_already_running` counts as success. Device list loading,
  including the quiet `sunshine_unavailable` waiting/retry logic, starts again
  from a fresh period after a restart.

## Create console, firewall, devices and pairing (T4)

The consoles view implements S1, S2, S3 and S7 without a replace flow:

- **Create console**: `+ Nueva consola` (or `Crear mi primera consola` in the
  empty state) asks only for the name and sends `add_console` (`POST
  /config/consoles`); the daemon chooses the first free index and port, and the
  card shows the created console's index, name and port. Double submits are
  guarded. An unreadable or lost create answer (`timeout`, transport loss or a
  response without a usable console) is shown as an unknown outcome, never as
  success or failure: the form says the console may or may not exist, blocks a
  second create, and resolves it by refetching the console list; if the new
  console appears later in the list, the form closes and its setup (firewall
  step) runs. While there is no connection, «Actualizar lista» is disabled and
  the notice says the list will update when the connection returns.
- **Firewall**: right after creating a console the card explains before any
  system prompt appears why the password is asked ("Te pedirá la contraseña de
  tu usuario en la ventana del sistema; solo se abren los puertos de esta
  consola. La aplicación nunca pide ni guarda tu contraseña") and offers
  `Abrir el firewall` / `Ahora no`. Every card also always offers a quiet
  action in its network section to open that console's firewall
  (`Si Moonlight no la encuentra, abre el firewall de esta consola`) without
  claiming the firewall's current state: it never says the firewall is open or
  closed until the person opens it, and the notice about a newly created
  console is only for first-time setup. Opening calls the narrow
  `open_console_firewall` Tauri command described above. If the person skips,
  cancels the pkexec prompt (126), has no authorization agent (127), misses the
  installed helper or the helper fails, the console stays created and the card
  stays in a closed state showing the exact remedy command
  `ocd console firewall <n> open`, the Spanish reason and the error code, with a
  retry button. On the 5-minute deadline the answer says the outcome is unknown
  and that the privileged helper may still be running and change the firewall;
  a retry while that attempt is still alive returns `firewall_pending` instead
  of piling up processes. The page never renders a password field, never
  receives or logs the system password, and the daemon gains no firewall
  endpoint or privileges.
- **Devices**: `GET /consoles/{n}/devices` is fetched for each running console
  (`devices` operation) and every paired device from the API is listed, with
  `Deshabilitado` when `enabled` is false; consoles that already have several
  devices list them all. A console is only known empty from the answer of a
  `devices` request for that console instance, in this running period and this
  connection, newer than any pairing or unpairing attempt. Anything else is
  shown as unknown (stopped consoles, loading, a failed refresh, or a device
  record the app cannot read) with how to find out (turn it on, retry) and
  never offers pairing or the PIN field; a response without a `devices` array
  is a failed read, not an empty list, and an unreadable device record makes
  the console unknown (naming the `ocd console unpair <n> --all` command) rather
  than claiming it is empty. Unreadable waiting pairing requests are counted and
  named in the panel as unreadable instead of being treated as no requests.
  Devices are refetched on reconnect and after every pairing attempt (success
  or error, including failures whose fields say a device may be paired).
  While a just-started console's Sunshine is still booting,
  `sunshine_unavailable` on the device list is treated as starting, not as a
  final error: the DISPOSITIVO section shows a calm waiting text (no error
  alert, no pairing offered and no claim that there is no device) and retries
  every 1.5 s automatically until it answers, bounded to 60 s from the first
  query (so a console already running when the page opens gets the same quiet
  retry). After that grace period the usual error with `Reintentar` appears,
  and `Reintentar` starts a fresh attempt with a fresh grace period. Other
  device-list errors still show immediately. Stopping or restarting the
  console, changing its instance, reconnecting or unmounting the card cancels
  pending retries, and a stale answer from an earlier run never overwrites a
  newer one.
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
  the selected request changes. A wrong PIN keeps its clear message
  (`pin_rejected`, saying Moonlight will show a new PIN/request) instead of
  turning into an expired-request message; any new request clears old pairing
  messages, and all waiting requests stay listed after auto-selection. On
  success the panel closes, devices are refreshed, the card shows the device
  and a notice says the console is ready, with no dead ends; that ready notice
  disappears as soon as it stops being true (after unpairing or when the
  console is turned off). Create errors use Spanish titles/bodies with the daemon message only as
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
until edited) and the home choice, and sends `add_profile` (`POST
/config/profiles`). By default it omits `home`: the daemon creates or safely
reuses the private default folder `$XDG_DATA_HOME/open-console-profiles/<id>`
(or `$HOME/.local/share/open-console-profiles/<id>`; see ADR 0007). The person
can instead choose an existing folder and type its path, which the daemon
validates and registers in place; this view adds no file-picker dependency.
The submit button and `+ Nuevo perfil` are disabled and guarded against double
clicks while the request runs;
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
present) and whether the PC has data to import (`pc_has_data`). Configured local
games from a new daemon also carry `pc_status` (`found`/`ambiguous`/`none`) and
`pc_candidates` (`from`, `origin`, `last_used`, `size`): `found` shows the same
one-button import as Steam games with a plain Spanish line saying when the PC
data was last modified (`Datos del PC modificados por última vez el 29 de
diciembre`), without asking for a folder, and sends that candidate's `from` so
`ocd` cannot resolve to another one meanwhile; `none` says plainly `No
encontramos partidas de este juego en el PC`; `ambiguous` lists the candidates
described by last modified date and size (not raw paths, omitting unknown values)
with one `Importar estas partidas` button each; choosing another folder is always
secondary under `Usar otra carpeta`. Old daemons
without these fields keep the previous local behaviour (explicit PC prefix
input as the main path). Empty and load-error states are separate:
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
prefix to the profile, the auto-resolved PC data for a local game, or the typed
PC folder when using `Usar otra carpeta`; the PC copy is never changed). When the game already exists in the profile, `ConfirmDialog`
asks for confirmation naming the exact profile and game, saying the save will
be replaced and the previous copy is kept as a backup and never deleted. The
confirmation is bound to the facts it showed (profile instance, source, game id
and name, `in_profile`, `pc_has_data`, the explicit `from` path, the chosen
candidate still being listed and the connection session), and names the source
with its date and size when it came from a candidate; if the connection leaves
ready or a refetch changes any of them, the dialog closes and nothing is sent;
`replace: true` only leaves from a live confirmation for that exact profile and
game. Text left in `Usar otra carpeta` never overrides the shown candidate. Cancel/Escape sends nothing,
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
`saves_source_ambiguous`, `saves_not_found`, `profile_not_found`,
`game_not_found`, `invalid_saves_path`, `bad_request`, `invalid_game_id`,
`invalid_game_source`, `daemon_not_ready` and `io_error` get Spanish messages that state only what the code proves, with the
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
`Example local game` (as an old-daemon local entry without the additive fields);
`?profiles=empty` and `?saves=empty` show the empty states; `?import=slow` keeps a copy busy long enough to see elapsed time and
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
  generated/local entries carry `dir`, `exe`, `proton`, `reason`, `detected`,
  `proton_default` on configured and detected entries and (detected only)
  `launch_options`/`args` from the admin API. When `proton_default` is `true`
  the card shows `Proton por defecto del PC (<effective Proton>)`; when `false`
  or absent it shows the value as before. The origin is
  «Acceso directo de Steam» only when the API says so (`detected: true` or an
  additive link field); otherwise configured local games show the neutral
  `Juego local`, never claiming «Añadido a mano». Unavailable reasons and
  detection notes come from ocd in English and are labelled as text from ocd
  (en inglés), like the doctor view.
- **Rescan**: `Buscar juegos` sends the allow-listed `rescan_games`
  (`POST /games/rescan`), guards double clicks, shows the Spanish error for
  `library_unavailable`/`daemon_not_ready`/connection failures and refreshes
  the shared games list from the store afterwards.
- **Confirm detected**: the form is prefilled with name, folder, executable,
  Proton and arguments, all editable. Detected entries use the same
  `proton_default` rule as configured ones: when `true` the Proton field
  starts empty with the hint `Por defecto del PC: <effective Proton>`, and
  when `false` it shows the shortcut's chosen Proton. An untouched Proton is
  omitted from a first confirmation too, so the daemon stores the shortcut's
  own Proton if it has one and nothing (the PC default) if it does not; a
  Proton typed by the person, or a touched empty field (`""`, the explicit PC
  default), is sent as shown. With an older daemon that omits
  `proton_default` the app keeps today's behaviour: it shows `proton` as a
  value and sends it untouched. Arguments are one row each with
  `Añadir argumento` / `Quitar` buttons: a row is one complete argument, an
  empty row is an empty argument, and spaces or line breaks inside a row survive
  exactly (so `["a b", "", "\"q\""]` and arguments containing newlines
  round-trip without loss). An untouched arguments field is omitted from the
  request so the daemon uses the detected arguments; editing any row sends the
  exact list. When the daemon could not turn `launch_options` into `args`
  (`%command%`, environment assignments, unbalanced quotes…), the complete
  `launch_options` string and its reason are shown next to the empty arguments
  rows. The form always sends `from: <detected-id>` (the detected entry's
  original id) so linking is explicit, omits an untouched Proton when the
  daemon reports `proton_default`, and sends the Proton field as shown when
  touched (`""` when emptied explicitly selects the PC default). Opening a game form
  focuses its first field; cancelling or saving returns focus to the control
  that opened it or to the card. Confirming stores the game as `pending`;
  `linked_shortcut`, `hint` and `link_hint` in the answer are handled: the hint
  names other detected shortcuts in the same folder and offers a `Vincular con
  <name>` button. Linking is an edit: it sends only `edit: true`, the latest
  required fields from `GET /games` (name, folder, executable) and `from`,
  leaving `args`, `no_conhost` and `proton` absent so they are kept; it has no
  local comparison that can silently skip, and a missing game or daemon refusal
  is shown on the card.
- **Add by hand**: `+ Añadir a mano` uses the same form and sends the
  allow-listed `add_game` (`POST /config/games`, no `from`), which adds a
  `ready` game at once as documented in `docs/API.md`; the form says so before
  submitting. The id is derived from the name until edited.
- **Edit confirmed**: `Editar datos` / `Editar datos y volver a probar` uses
  `confirm_game` with `edit: true` (sent for edits only, never for confirm or
  add) and without `from`; configured games from `GET /games` carry `args` and
  `no_conhost`, so the form is prefilled with them (plus name, folder,
  executable and Proton) and the person can edit arguments by rows and the
  `Desactivar conhost (conhost.exe=d)` option. Untouched arguments are omitted
  from the edit (the daemon keeps them, so an empty argument is never lost) and
  untouched Proton is omitted too (the daemon keeps the stored value instead of
  pinning today's effective default); changing Proton sends the typed text, or
  `""` when emptied to explicitly use the PC default. A game that uses the PC
  default (`proton_default: true`) opens with an empty Proton field and the
  default hint, so an untouched edit or first confirmation omits Proton
  instead of pinning the resolved default; typing a Proton value sends it
  explicitly. Before saving, the form
  warns that changing a ready game makes it pending until it is tested again
  and that consoles stop seeing it; an edit that changes nothing keeps a ready
  game ready and the card says it is still ready, and the answer's real `state`
  always drives the result and announcement (a link-only edit can stay ready).
  With an older daemon that does not return `args` or `no_conhost`, the form
  keeps a truthful notice that current arguments are not returned and omits
  those untouched fields from the edit request. A confirm answer's additive
  `warning` (for example launch options that could not be carried) is shown as
  text from ocd in English. The daemon refuses edits while the game is open or
  being tested or for a changed folder or mounted game; its real code and
  message stay beside the form.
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
  the daemon resyncs/restarts, the answer is a connection loss or the console
  is stopped during the test (approval is no longer offered and it says the
  outcome is unknown and must be tested again) — never claimed as success.
  `Sí, funciona` sends `test_game_result` `worked:true`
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
- **Prefix-installed games (T13)**: an admin game carrying additive
  `prefix_installed: true` shows that it lives inside a Steam prefix and that
  each profile prepares its own prefix the first time in a private host temp
  outside the slot view, without receiving the PC's `drive_c/users` saves or
  prefix Steam client folders unless they are imported. While a profile prefix is being seeded
  the console session game has stage `preparing_prefix`; the console card and
  the test panel show it in Spanish (preparing the prefix may take longer than
  a normal opening) and the test panel stays in its starting state until the
  daemon-owned seed and launch finish. `game_running_on_pc` (the PC is using
  that prefix) and `insufficient_space` (checked on the real size to copy)
  have their own Spanish messages in `lib/games.js`; a refused launch leaves
  the game and prefix untouched.
- **Error codes**: `library_unavailable`, `daemon_not_ready`, `invalid_config`,
  `invalid_operation`, `invalid_game_id`, `config_in_use`,
  `config_write_failed`, `game_not_found`, `game_not_pending`,
  `game_not_ready`, `game_not_available`, `test_in_progress`,
  `test_not_started`, `game_running`, `game_running_on_pc`,
  `insufficient_space`, `console_not_running`,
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
see the starting state), `?test_result=refused|unknown` (test-result answer)
and `?consoles=free` (console 1 running with no open game, the whole test happy
path reachable from a fresh page). `confirm_game` with `edit: true` prefills
configured games' `args`/`no_conhost`/`proton_default`, keeps a ready game
ready when nothing changes, turns any change into pending, keeps current
values for absent arguments/conhost/Proton, records `proton_default` on
`add_game`/`confirm_game` (true when no Proton is pinned, and on a first
confirmation of a detected entry absent `proton` keeps the shortcut's own
Proton or the default), and treats `proton: ""` as the explicit PC default;
it refuses edits while the game is open or has a test in progress
(`test_in_progress`/`game_running`) or when the game does not exist
(`game_not_found`). `add_profile` without `home` gets a default fake home and an
empty home is rejected.

## Doctor view (T8)

`Doctor` is registered in `App.svelte`'s `SECTIONS` with `Consolas` and
`Perfiles` and follows the doctor screen of
`design/desktop-app/02-consolas-primero.html`. The `ocd doctor --json` review
itself stays read-only: it never asks for a password, never changes the host
and never executes anything. Since T12 the view can also run the fixed
allowlisted `action` objects from that JSON with an explicit button (S12); it
never runs commands from prose, and fixes that install files or packages keep
only their command under a collapsed detail.

- **Reachable in every connection state**: the tabs are always present, and
  the connecting, rebuilding and stopped screens keep their full-screen state
  for the other sections but offer `Ir al doctor`. Switching to the doctor
  works with the daemon stopped or not ready, and switching section during a
  run does not cancel it (the view stays mounted and keeps its last result).
- **Binary rule**: the Tauri command resolves `$HOME/.local/bin/ocd` — the same
  path the installed user unit runs (`ExecStart=%h/.local/bin/ocd serve` in
  `packaging/systemd/ocd.service`). Before spawning it validates that the path
  is a regular file, has an execute bit, is owned by the current user or root,
  and is not writable by other users or by its group; symlinks are followed and
  the target must satisfy the same rule. A group-writable binary is refused
  telling to install it with mode 755. Missing or untrusted binaries return a
  clear Spanish answer (`doctor_binary_missing`, `doctor_binary_untrusted`).
- **Invocation**: fixed arguments `doctor --json`, no shell, no arguments from
  the page, stdin closed, deterministic `PATH` matching the unit, stdout capped
  at 128 KiB and stderr at 16 KiB (the readers keep draining so a huge output
  cannot deadlock). The whole run has a 60 s deadline; on timeout the child is
  killed (SIGKILL, so a child ignoring SIGTERM stops) and reaped (`doctor_timeout`).
  If the process finished but its output pipe was not closed within the output
  deadline it ends in `doctor_timeout_output`, saying the output may be
  incomplete instead of hanging the app. Only one run is allowed at a time
  (`doctor_busy`), and the page also disables the button while running. An
  older `ocd` without `doctor --json` (exit 2 with the unknown-command/usage/
  unknown-option text) returns `doctor_unsupported` with a clear "update ocd"
  answer.
- **Result**: exit `0` or `1` with a valid version 1 JSON document
  (`{"version":1,"checks":[{"id","status","found","fix","commands","action"?}]}`)
  is a normal result. The whole document is validated first; malformed fields
  reject it and no partial checks or commands are used. The optional `action`
  is validated leniently: an unknown or malformed action is ignored so the
  card falls back to the old command view while the rest of the result stays
  valid. The page maps the 20 stable check ids to Spanish titles and shows
  unknown ids with their raw name. Problems (`fail`) come first, then warnings
  (`warn`), skipped (`skip`) and `ok`; each card shows the found text and the
  fix/check command exactly as `ocd` printed them (English, clearly labelled as
  coming from ocd). A result that contradicts its exit code is called out
  instead of shown as all well.
- **Commands and time**: every fix/check text is shown as selectable text with
  a `Copiar comando` button (clipboard API with a textarea selection fallback);
  for a card with an action button the command lives inside a collapsed
  `<details>` detail, not as the main path. The result says
  `Última revisión: HH:MM:SS` and offers `Volver a revisar`. The running state
  only says `Revisando el PC…` with no fake progress bar or percentage.
- **Actions (T12)**: a card with a valid `action` shows its primary button
  (`Comprobar el firewall`, `Abrir el firewall`, `Iniciar el servicio`,
  `Habilitar e iniciar el servicio`, `Cargar el driver NVIDIA`,
  `Cargar el módulo uhid`, `Activar Avahi`, `Regenerar el CDI`). The page sends
  only the normalized action to `runDoctorAction`, explains in one line when a
  password is needed and how many prompts to expect before the first one (for
  example `Tienes 2 consolas: te pedirá la contraseña 2 veces`, because the
  helper checks one console per call; opening several consoles is one prompt),
  disables actions while one runs, maps every error code to clear Spanish copy
  (`action_cancelled`, `action_not_authorized`, `action_no_agent`,
  `action_not_started`, `action_helper_missing`, `action_timeout`,
  `action_busy`, `invalid_action`, `action_failed`) and repeats the doctor run
  after success. A manual `Volver a revisar` clears old action errors. A skipped
  firewall check shows the privileged result per console with that console's
  own checked time (plus the date when it is not today); app-level
  `firewallFacts` keep it visible across the unprivileged re-run only for
  consoles the current doctor run lists, drop facts when the daemon reconnects
  and when the live console list changes (a removed console or a recreated
  index/name/port starts unknown and in-flight replies for it are dropped), and
  are ordered by a sequence so a slow check never overwrites a later open from
  the consoles view; a doctor re-run while an open from the consoles view waits
  keeps that open's result. A closed/partial state turns the primary button into
  `Abrir el firewall` and keeps a secondary `Volver a comprobar`; a successful
  open updates it to open, and the page never sends an open for a console not
  listed in the current action. Running and failed action identity is
  independent of the facts: an open shows `Abriendo el firewall…` while pending, a
  cancelled/refused/not-started open keeps the earlier closed result (nothing
  changed) and shows its error code, while a timeout or failed action drops the
  old result because the outcome is unknown. A cancelled multi-console check
  keeps the states already obtained and names the consoles not checked. Headline,
  counts and card badge use the effective result (doctor plus valid privileged
  facts): all listed consoles open makes the check correct and hides ocd's raw
  `needs root` found line, and any closed/partial state is a problem; failure
  copy does not point to a command when the card has a button. Console identity
  for fact pruning is the console data available (index, name and port); a
  removal and recreation of the same index with the same name and port between
  two snapshots cannot be distinguished and is only cleared by the next doctor
  run, reconnect or other invalidation.
- **Other failures**: a signal, any exit other than 0/1, a timeout/error from
  the host (including `doctor_timeout_output`), truncated output, invalid or
  empty JSON is shown as a failure with its truthful cause and bounded
  stderr/stdout text; nothing is presented as a completed diagnosis.
- **Fake bridge**: `?doctor=ok|problems|warnings|skipped|unknown|malformed|huge|exit2|signal|no-output|missing|not-executable|old|timeout|busy|slow`
  (and `?doctor_ms=<n>`) lets the page be reviewed in the browser without
  touching the installed `ocd`; its checks include the T12 actions and
  `runDoctorAction` supports `?doctor_action=cancel|wrong|noagent|missingpkexec|missinghelper|timeout|busy|fail|invalid`
  plus `?firewall_state=open`. `?connection=stopped&doctor=problems` shows the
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
`packaging/applications/io.github.nicolasmunozc.open-console.desktop`. Its id and
icon (`desktop/shell/icons/io.github.nicolasmunozc.open-console.svg`) match the
GTK application id the shell sets (`io.github.nicolasmunozc.open-console`,
`enableGTKAppId: true` in `tauri.conf.json`). Its `StartupWMClass` is
`open-console-desktop`, the window class the app really gets: GTK 3 takes the
Wayland xdg-toplevel app id from the program name (glib's `g_get_prgname`,
the installed binary) and tao never sets a window role, so the GTK application
id is not the Wayland app id (the owner's Hyprland reports
`open-console-desktop` in `hyprctl clients`, L18). The shell logs the real
value (`window: created wm_class=open-console-desktop`) from its
`WINDOW_CLASS` constant and `crates/ocd/tests/packaging.rs` ties the entry's
`StartupWMClass` to it.

One instance: `src/single_instance.rs` takes an advisory lock
(`$XDG_RUNTIME_DIR/open-console/open-console-desktop.lock`) and binds a private
Unix socket (`open-console-desktop.sock`, mode 0600) in the same
`$XDG_RUNTIME_DIR/open-console/` directory `ocd` uses. It creates the directory
with mode 0700 only when missing, never changes an existing directory's
permissions and never touches `ocd`'s files. A second start sends the fixed
`show` request and exits 0 when the running instance acknowledges it; the
primary shows, unminimizes and focuses the window. If another process holds the
lock but does not answer the show request, the second start exits 1 after
logging why (it does not start a second window and does not disturb the lock
holder; a stale lock is recovered by the next start). A stale socket left by a
crash is recovered by the next start, garbage or unknown requests are ignored,
and a missing/relative `XDG_RUNTIME_DIR` logs the reason and starts normally
without the socket. Tests use temporary runtime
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
#                ?consoles=free  (console 1 running with no open game: test happy path)
#                ?profiles=empty  (no configured profiles)
#                ?saves=empty     (profiles list no saves)
#                ?import=slow     (8 s import, shows busy/elapsed)
#                ?import=drop     (connection drop during import)
#                ?import_error=game_running_on_pc (or another import error code)
#                ?pairing=several|none|timeout|has_device|expired
#                ?firewall=cancel|missing|fail
#                ?doctor=ok|problems|warnings|skipped|unknown|malformed|huge|exit2|signal|no-output|missing|not-executable|old|timeout|busy|slow
#                ?doctor_action=cancel|wrong|noagent|missingpkexec|missinghelper|timeout|busy|fail|invalid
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
  that accepts only a validated console number, `run_doctor`, which takes no
  page input at all and runs only the validated `~/.local/bin/ocd` with the
  fixed `doctor --json` arguments (no shell, bounded output/time, one run at a
  time), and `run_doctor_action`, which accepts only a structured doctor
  action: its id is a key into a fixed Rust allowlist, console numbers are
  validated 1..8, CDI action ids map in the host to a closed list of fixed
  literal output paths, all program paths are fixed absolute paths, no shell
  or page-supplied environment/path is used, and only one action runs at a
  time.
- The window disables devtools and drag-and-drop, denies permission requests,
  blocks navigation outside the local page, new windows and downloads.
- The page never gets a free path, method, program or socket name from the
  host; the admin socket path is resolved in Rust, validated profile/game/device
  identifiers are inserted into fixed routes only, and the firewall command
  uses fixed absolute program paths (`/usr/bin/pkexec`,
  `/usr/lib/open-console/oc-firewall`), fixed arguments and the validated
  console number, with no shell and no environment or command supplied by the
  page. Doctor action cards only send the normalized `action` object; the host
  executes fixed absolute `/usr/bin/pkexec` (or `/usr/bin/systemctl` for the
  user service) with fixed arguments, never a command or path taken from the
  page or the doctor's prose. Pairing PINs are redacted from Rust `Debug`
  output, parse errors and logs, and the page never logs or announces them.
