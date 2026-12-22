# `ocd` local API

Contract for phase 1 (`ocd serve`, T5e2). The daemon speaks HTTP/1.1 with JSON over Unix sockets, plus a WebSocket for events. There is no TCP listener.

## Sockets and permissions

| Socket | Who connects | Scope |
| --- | --- | --- |
| `$XDG_RUNTIME_DIR/open-console/ocd.sock` | Desktop app, CLI, scripts | Admin API: everything |
| `$XDG_RUNTIME_DIR/open-console/consoles/<n>/ocd.sock` | The launcher inside console `n` | Slot API for console `n` only |

- The runtime directory `$XDG_RUNTIME_DIR/open-console` and the per-console directories are mode `0700`; socket files are mode `0600`.
- The host directory `$XDG_RUNTIME_DIR/open-console/consoles/<n>/` is created before console `n` starts and mounted read-only at `/run/oc-api` inside that console only (container contract version `2`).
- A slot's identity is the socket it connected to, never a request field. Admin routes do not exist on a slot socket and return `404`.
- Only the console's session sees `/run/oc-api`; profile processes never do.

## Startup, lifecycle and consistency

- One daemon per user. A lock file `$XDG_RUNTIME_DIR/open-console/ocd.lock` refuses a second daemon with a clear error. A stale socket left by a crash is replaced after taking the lock.
- Before serving operations, `ocd` rebuilds state from running containers. While podman is not answering it retries with backoff and every request except `GET /status` returns `503 daemon_not_ready`.
- `SIGTERM` and `SIGINT` stop the daemon cleanly and remove its sockets; console containers keep running. A restarted daemon rebuilds from those containers and the slot sockets are recreated under `/run/oc-api`.
- Orchestrator operations run on blocking threads. A client disconnect during a slow operation does not cancel it or drop its reservation; `status` and other consoles stay responsive.
- Background rechecks run every `OCD_RECHECK_INTERVAL_MS` (default `1000`) and recheck `Unknown` and `Active` consoles. State changes and library change warnings are published as events.
- Config reload validates the whole file and applies it atomically or rejects it leaving the current configuration untouched. Added profiles and consoles appear; removing or changing a profile/console in use, or the library while any console uses it, is refused with `409 config_in_use`.

## Limits

- Request body: at most `65536` bytes (`413 body_too_large`).
- Reading a request (headers and body): `5` seconds (`OCD_READ_TIMEOUT_MS` for tests; `408 request_timeout`). Operation time is not bounded by this timeout.
- Concurrent connections per socket: `64` (`OCD_MAX_CONNECTIONS` for tests); connections above the limit are dropped.
- Per-client event queue: `16` events (`OCD_EVENT_QUEUE_CAPACITY` for tests); a slow client that fills it is dropped without blocking other clients or requests.

## Error shape

Every error response has the same shape:

```json
{"error":{"code":"profile_in_use","message":"profile 'a' is in use by console 1"}}
```

`code` is stable and machine-readable; `message` is a human message. On a slot socket, messages never contain profile homes, host paths, other consoles' internals or podman output; an in-use profile says `en uso en <console name>` (for example `en uso en TV comedor`).

| HTTP | Codes |
| --- | --- |
| 400 | `bad_request`, `invalid_json`, `invalid_config`, `invalid_console_index`, `invalid_game_source` |
| 404 | `not_found`, `console_not_found`, `profile_not_found` |
| 405 | `method_not_allowed` |
| 408 | `request_timeout` |
| 409 | `console_busy`, `console_has_session`, `console_not_active`, `console_not_running`, `console_already_running`, `console_not_unknown`, `console_pending`, `profile_in_use`, `profile_may_be_in_use`, `profile_home_missing`, `profile_not_mounted`, `library_in_use`, `launch_requires_active`, `contract_mismatch`, `update_not_available`, `stale_operation`, `rebuild_already_done`, `config_in_use`, `port_busy`, `path_overlap`, `container_conflict`, `helper_usage_or_state`, `helper_profile_not_mounted` |
| 413 | `body_too_large` |
| 500 | `internal_error`, `helper_setup_failed`, `helper_stray_state`, `helper_unexpected_exit`, `invalid_port_block`, `port_probe_failed`, `invalid_mount_path`, `subgid_invalid`, `io_error`, `user_lookup_failed`, `container_not_removed`, `stop_unconfirmed` |
| 502 | `podman_failed`, `podman_unexpected_output`, `invalid_helper_status`, `console_not_ready` |
| 503 | `daemon_not_ready`, `podman_unavailable`, `library_unavailable`, `host_setup_missing`, `host_group_missing`, `image_missing`, `container_start_pending`, `socket_error` |
| 504 | `runtime_timeout` |

Mapping lives in one place (`crates/ocd/src/api.rs`); adding a variant to `OrchestratorError`, `RegistryError` or `RuntimeError` fails to compile until it has a code and status.

## Common objects

```json
// Admin profile entry
{"id":"a","name":"Profile A","state":"in_use","console":1,"console_name":"TV comedor","message":"en uso en TV comedor"}

// Slot profile entry (no console number, no home)
{"id":"a","name":"Profile A","state":"in_use","console_name":"TV comedor","message":"en uso en TV comedor"}

// Free profile
{"id":"b","name":"Profile B","state":"free"}

// Session
{"state":"active","profile":"a","access":"play"}
{"state":"idle"}
{"state":"switching","profile":"b","old_profile":"a","access":"play"}
{"state":"stop_failed","profiles":["a"]}
```

- Profile `state`: `free`, `in_use`, `conflict`, `unknown`. `message` is present when relevant; in-use text is always `en uso en <console display name>`.
- Session `state`: `idle`, `starting`, `active`, `switching`, `stopping`, `stop_failed`, `start_failed`, `blocked`, `unknown`. `access` is `play` or `update`.
- Console:

```json
{"index":1,"name":"TV comedor","port":28989,"running":true,
 "session":{"state":"active","profile":"a","access":"play"}}
```

- Game: `{"source":"steam","id":"332310","name":"LEGO Worlds","fully_installed":true}`. Games are identified by `source` + `id`; other sources fit later.
- Status: `{"ready":true,"rebuild_error":null,"version":"0.1.0","recheck_interval_ms":1000}`.

## Admin API

### `GET /status`

Available while rebuilding: `200` with `ready:false` and a `rebuild_error` string (other routes return `503 daemon_not_ready` until ready).

### `GET /profiles`

`200 {"profiles":[<admin profile>, ...]}`.

### `GET /consoles`

`200 {"consoles":[<console>, ...]}` ordered by index.

### `POST /consoles/{n}/start`

`200 {"console":1,"running":true}`. Rechecks the console port block before starting.

### `POST /consoles/{n}/stop`

`200 {"console":1,"running":false}`. Releases any session; a failed stop keeps the reservation held (`stop_unconfirmed`/`container_not_removed`).

### `POST /consoles/{n}/recheck`

Re-examines an `Unknown` or `Active` console.

```json
// 200
{"console":1,"outcome":"active","profile":"a"}
{"console":1,"outcome":"idle"}
{"console":1,"outcome":"start_failed","profile":"a"}
{"console":1,"outcome":"unknown"}
{"console":1,"outcome":"vanished"}
```

### `POST /consoles/{n}/profile`

Request: `{"profile":"a"}` (`{"id":"a"}` is accepted as an alias). Reserves the profile and mounts it.

```json
// 200
{"console":1,"profile":"a","state":"active"}
// 409 when another console holds it (admin message names console 1)
{"error":{"code":"profile_in_use","message":"profile 'a' is in use by console 2"}}
```

### `DELETE /consoles/{n}/profile`

`200 {"console":1,"profile":null,"state":"idle"}`.

### `GET /games`

`200 {"games":[<game>, ...]}` from the read-only PC Steam library. `503 library_unavailable` if it cannot be read.

### `POST /consoles/{n}/launch`

Request: `{"source":"steam","id":"332310"}`. Requires an active profile.

```json
// 200
{"console":1,"launched":{"source":"steam","id":"332310"}}
// 409 when no profile is active
{"error":{"code":"launch_requires_active","message":"console 1 has no active profile; pick one first"}}
```

### `POST /config/reload`

Reloads and validates the config file as a whole.

```json
// 200
{"reloaded":true,"profiles":3,"consoles":2}
// 400 invalid_config or 409 config_in_use (current config untouched)
```

### `GET /events`

WebSocket. See [Events](#events).

## Slot API

Mounted at `/run/oc-api/ocd.sock` inside console `n`. The console number comes only from the socket. Admin routes such as `/consoles`, `/config/reload` or `/status` do not exist here and return `404 not_found`.

### `GET /profiles`

`200 {"profiles":[<slot profile>, ...]}`. Contains only id, name, state, and for an in-use profile the display name and `en uso en <name>` message. No homes or paths.

### `POST /session/profile`

Request: `{"profile":"a"}` (`{"id":"a"}` alias). Reserves the profile for this console.

```json
// 200
{"profile":"a","state":"active"}
// 409 from another console
{"error":{"code":"profile_in_use","message":"en uso en TV comedor"}}
```

### `DELETE /session/profile`

`200 {"profile":null,"state":"idle"}`.

### `GET /session`

`200 {"session":<session>}`.

### `GET /games`

`200 {"games":[<game>, ...]}`; safe messages on errors.

### `POST /session/launch`

Request: `{"source":"steam","id":"332310"}`.

`200 {"launched":{"source":"steam","id":"332310"}}`.

### `GET /events`

WebSocket. See [Events](#events).

## Events

`GET /events` (both sockets) upgrades to WebSocket and sends JSON text frames.

The first frame is always a full snapshot at the current sequence:

```json
{"type":"snapshot","seq":12,"snapshot":{...}}
```

Then changes are sent in order with no gap between the snapshot and subsequent events:

```json
{"type":"state","seq":13,"snapshot":{...}}
{"type":"library_warning","seq":14,"warning":{
  "kind":"changed","console":1,"appid":332310,"name":"LEGO Worlds",
  "old_build_id":10,"new_build_id":11,"old_state_flags":4,"new_state_flags":4,
  "message":"console 1: library app 'LEGO Worlds' (332310) changed while mounted: build 10 -> 11, StateFlags 4 -> 4"
}}
```

- Admin snapshots: `{"ready":true,"rebuild_error":null,"profiles":[...],"consoles":[...]}`.
- Slot snapshots: `{"ready":true,"console_name":"TV comedor","profiles":[...],"session":{...}}` with slot profile entries only (no homes, paths or other console details).
- A library warning describes a changed app or an unreadable library while a console has it mounted; slot sockets receive warnings for their own console and never a host path.
- `seq` is monotonic per daemon. A client that cannot keep up has its bounded queue filled and is dropped; other clients and requests are unaffected.
