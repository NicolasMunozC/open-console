# Desktop app (T2 scaffold)

The desktop admin app: a Tauri 2 shell (`desktop/shell`) around a Svelte 5
page (`desktop/page`). It talks to `ocd` only over the admin Unix socket
`$XDG_RUNTIME_DIR/open-console/ocd.sock` and the WebSocket `/events`; it never
opens TCP and never connects to a console slot socket. This task builds the
scaffold: admin client, bridge, connection state, event invalidation and tests.
The look and views are designed separately, so the page is a plain unstyled
shell that only shows the connection state.

## Layout

```text
desktop/
  page/                 Svelte 5 + Vite page (same versions/build as launcher/page)
    src/bridge.js       single bridge entry point (interface)
    src/bridge.tauri.js real Tauri 2 events/commands adapter
    src/bridge.fake.js  in-memory fake bridge for browser development and tests
    src/store.js        JSDoc-typed store: connection state + event invalidation
    src/App.svelte      plain unstyled connection-state shell
    tests/              Vitest (jsdom) store, bridge, app and build checks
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
The fake bridge uses in-memory sample data, supports `?connection=connecting|
ready|rebuilding|stopped` (default: connecting then ready after 250 ms) and
lets tests inject connection changes, events and request failures.

`src/store.js` is typed by JSDoc: it tracks the connection state, applies
snapshot/state events, updates `ready`/`rebuild_error`, keeps `stale` flags per
resource and refetches after a reconnect (`resync` invalidates everything;
`library_warning` refetches games; `game`/`game_ended` refetch consoles;
`game_details` marks that detail stale). A per-resource generation number makes
an invalidation that lands during an in-flight fetch queue exactly one more
fetch, and discards an older HTTP answer so a newer event snapshot always wins.
Request failures keep the daemon's `code` and `message` per resource in
`state.errors[resource]` (with `state.error` as the latest active error), cleared
only by that resource's success, and leave previous data intact. A replayed
snapshot while the connection is `stopped` or `connecting` is ignored and cannot
mark the daemon ready or old data fresh; `main.rs` also clears its replay buffer
whenever the connection is not `ready`. The Tauri bridge cancels and unlistens a
pending `start()` when the last subscriber leaves, so later subscriptions never
duplicate listeners.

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
