# Desktop app

The desktop admin app: a Tauri 2 shell (`desktop/shell`) around a Svelte 5
page (`desktop/page`). It talks to `ocd` only over the admin Unix socket
`$XDG_RUNTIME_DIR/open-console/ocd.sock` and the WebSocket `/events`; it never
opens TCP and never connects to a console slot socket. The current page has the
consoles view (T3) inside the scaffold from T2: admin client, bridge,
connection state, event invalidation and tests.

## Layout

```text
desktop/
  page/                 Svelte 5 + Vite page (same versions/build as launcher/page)
    src/bridge.js       single bridge entry point (interface)
    src/bridge.tauri.js real Tauri 2 events/commands adapter
    src/bridge.fake.js  in-memory fake bridge for browser development and tests
    src/store.js        JSDoc-typed store: connection state + event invalidation
    src/App.svelte      frame: header, daemon state, section list + confirm dialog host
    src/views/          section views (ConsolesView for T3)
    src/components/     reusable ConsoleCard and ConfirmDialog components
    src/lib/            plain .js text/state/focus/inert helpers
    src/styles.css      shared admin UI tokens and common component styles
    tests/              Vitest (jsdom) store, bridge, app, view and build checks
  shell/                Tauri 2 host, own Cargo workspace and Cargo.lock
    admin/              oc-admin library crate (HTTP/1.1 JSON + WebSocket client)
    src/main.rs         Tauri commands/events and locked-down window
    capabilities/       minimal permissions (listen/unlisten only)
    tauri.conf.json     strict CSP, no remote content
  README.md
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

Events (host -> page):

- `admin:connection`: `"connecting" | "ready" | "rebuilding" | "stopped"`.
- `admin:event`: one `ocd` admin event JSON object, or the synthetic `resync`
  event after a reconnect.

The page bridge (`src/bridge.js`) resolves to `bridge.fake.js` in development
and tests and `bridge.tauri.js` in production builds, as `launcher/page` does.
The fake bridge uses in-memory sample data (two consoles, one running with a
session/game and one stopped), mutates consoles on `start_console` /
`stop_console`, supports `?connection=connecting|ready|rebuilding|stopped`
(default: connecting then ready after 250 ms) and `?consoles=empty`, and lets
tests inject connection changes, events and request failures.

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
The Tauri bridge cancels and unlistens a pending `start()` when the last
subscriber leaves, so later subscriptions never duplicate listeners. If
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
  dead tabs/buttons. `App.svelte` carries a small data-driven section list
  rendered as the same single `Consolas` tab while there is one section; adding
  sections later gets navigation buttons. Creating consoles, pairing, profiles,
  games and doctor are T4-T8.
- Keyboard and mouse accessible: visible `:focus-visible` rings, labelled
  buttons and dialogs (`role="dialog"`, `aria-modal`, focus on cancel, Tab trap
  and focus containment), live regions for daemon state and action
  announcements, `role="alert"` for errors, and `prefers-reduced-motion`
  disables transitions. The layout collapses to one column and wraps the top
  bar in narrow windows.

Device names are not invented: `GET /consoles` does not include the paired
Moonlight device, so the card has no device line. `POST /consoles/{n}/start`
warnings are only available in that response and are shown until the next
action.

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
# For example: http://localhost:5173/?connection=stopped
#              http://localhost:5173/?consoles=empty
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
  `core:event:allow-unlisten`; all custom commands are allow-listed admin
  operations.
- The window disables devtools and drag-and-drop, denies permission requests,
  blocks navigation outside the local page, new windows and downloads.
- The page never gets a free path, method or socket name from the host; the
  admin socket path is resolved in Rust and validated profile/game/device
  identifiers are inserted into fixed routes only.
