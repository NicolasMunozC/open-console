# `ocd` local API

Contract for phase 1 (`ocd serve`, T5e2). The daemon speaks HTTP/1.1 with JSON over Unix sockets, plus a WebSocket for events. There is no TCP listener.

## Sockets and permissions

| Socket | Who connects | Scope |
| --- | --- | --- |
| `$XDG_RUNTIME_DIR/open-console/ocd.sock` | Desktop app, CLI, scripts | Admin API: everything |
| `$XDG_RUNTIME_DIR/open-console/consoles/<n>/ocd.sock` | The launcher inside console `n` | Slot API for console `n` only |

- `XDG_RUNTIME_DIR` must be an existing directory owned by the current user with mode `0700` (not accessible by group or others); otherwise the daemon and CLI refuse it. The runtime directory `$XDG_RUNTIME_DIR/open-console` and per-console directories are mode `0700`; socket files are mode `0600`.
- At a socket path, only an existing socket owned by the current user that is dead (`ECONNREFUSED`) is replaced. A regular file, symlink, directory, foreign socket or live socket is an error and is left untouched.
- The host directory `$XDG_RUNTIME_DIR/open-console/consoles/<n>/` is created before console `n` starts and mounted read-only at `/run/oc-api` inside that console only (container contract version `5`).
- A slot's identity is the socket it connected to, never a request field. Admin routes do not exist on a slot socket and return `404`.
- Only the console's session sees `/run/oc-api`; profile processes never do.
- Firewall rules are not part of this API: the daemon gains no privileges and exposes no firewall endpoint (admin or slot). Only the user's `ocd` CLI runs the installed `oc-firewall` helper through `pkexec`; see `docs/CONFIG.md`.

## Startup, lifecycle and consistency

- One daemon per user. A lock file `$XDG_RUNTIME_DIR/open-console/ocd.lock` refuses a second daemon with a clear error. A stale socket left by a crash is replaced after taking the lock (see the socket replacement rule above).
- Before serving operations, `ocd` rebuilds state from running containers. While podman is not answering it retries with backoff and every request except `GET /status` and config additions returns `503 daemon_not_ready`.
- `SIGTERM` and `SIGINT` stop the daemon cleanly and remove its sockets; console containers keep running (so stopping/restarting the systemd unit's `TimeoutStopSec` bounds only daemon shutdown, never a console's client close). A restarted daemon rebuilds from those containers and the slot sockets are recreated under `/run/oc-api`. The rebuild also restores each active console's `game` (`source`, `id`, `state`, optional `attention`, and the optional `stage`/`progress` when the helper status `game` object has them, same field names) from the helper status, so the game state in `opening`, `running` or `closing` survives an `ocd` restart. A helper status without `stage`/`progress` is tolerated (they become absent).
- One operation in flight per console, taken before any blocking thread is used and released when the operation ends, not when its client leaves. Admin lifecycle operations (`POST /consoles/{n}/start`, `stop`, `DELETE /consoles/{n}/profile` release) have priority: if an operation is already running they register as the next operation and wait for it to finish, bounded by that running operation's own timeouts (normal podman commands: 115 s default client timeout; ordinary profile stop/release/switch: 100 s exec limit with the image's own layered stop bound; background inspect/status commands: 5 s each). While an admin lifecycle operation is pending, new slot requests and rechecks on that console return `409 console_busy`, a pending slot request yields to it, and a slot can delay admin by at most its one running operation. Other user operations (slot pick/release/launch, admin pick/launch) return `409 console_busy` if another user operation is active or an admin is pending; they wait only for an in-flight background recheck. Rechecks always return/skip as `console_busy` when the console is busy. The blocking thread pool is bounded (`32` threads). A client disconnect during a slow operation does not cancel it or drop its reservation. Read routes (`/status`, `/profiles`, `/consoles`, `/games`, events) never wait on an operation, and one slow console does not block other consoles.
- Detection is event-driven: the daemon keeps one long-lived `podman events --format json --filter label=open-console.console` process. Only exact container-down statuses (`died`, `stop`, `stopped`, `remove`, `cleanup`) for a container carrying our `open-console.console` label wake a recheck of that console immediately; foreign containers, malformed JSON lines and all other statuses (including real Podman `create`, `init`, `start`, `attach`, `exec`, `exec_died`, and `kill`) are ignored. If the stream ends it is restarted with backoff (250 ms doubling to 30 s), and the child is killed with the daemon on clean shutdown and on `SIGKILL` (no orphan). A background recheck skips a busy console, gives its own 5 s timeout to each inspect/status podman command, and aborts between steps when a user/admin operation is pending so that operation skips ahead.
- A slow periodic safety pass remains: every 30 s by default for `Active` and running idle consoles, and faster with backoff for `Unknown` consoles (2 s doubling to 30 s). A vanished idle console stops showing as running and can be started again. Library change checks only read Steam manifests, at the 30 s pass and after a pick. State changes and library change warnings are published as events.
- Container lifecycle reads both Podman `State.Running` and `State.Status` on rebuild, adoption, recheck, start, stop and failed-start cleanup. Only definitely ended states (`exited`, `dead`, `created` that never ran, or absence) count as stopped leftovers; `stopping`, `removing`, `paused`, `restarting`, `initialized` and any unknown/missing status are `Unknown`: profiles stay held, start refuses without removing the container, and recheck/events/backoff resolve the console once the container is gone. In particular, `podman stop` reports `Running=false`, `Status=stopping` while Steam is still closing, so a daemon restarted mid-stop cannot free the profile early. If no container is tracked yet, start and stop inspect by name and adopt a container carrying our labels (a late `podman run` after a restart).
- Events publish the state when a reservation is taken (for example `starting` with the profile `in_use`) and again when it ends, whatever the outcome, so a subscriber that connects mid-pick receives the final correction. Library warnings are sent to a slot only for its own console.
- LAN discovery is host-side: `ocd serve` publishes each running console whose Sunshine session is ready as `_nvstream._tcp` (console `name`, stored base `port`, empty TXT) through Avahi on the system D-Bus (`org.freedesktop.Avahi`) and withdraws it on stop, crash, removal or daemon exit; a restarted daemon re-announces running consoles. Nothing from Avahi or D-Bus is mounted into slots. Only up, non-loopback LAN interfaces with usable IPv4 are announced (physical Ethernet/Wi-Fi or its bridge/bond/VLAN; container bridges, loopback and VPN/tunnel interfaces excluded; default-route interface ordered first). Names over 63 UTF-8 bytes are truncated for the announced label; collisions, including synchronous `AddService`/`Commit` rejections, resolve per console through Avahi's alternative-name flow (the console's configured name is unchanged, and two consoles with the same name are both listed with distinct announced names). Every D-Bus call and bus connection attempt has a bounded timeout (3 s by default); a missing, unresponsive or hanging Avahi/system bus never blocks start/stop or hides running consoles: discovery reports the reason, retries each console independently with exponential backoff, frees every entry group (or closes the bus connection if Free fails), logs one line per outage, and recovers when Avahi answers again. A stopped console is withdrawn even while no LAN interface exists or after an earlier error. `[discovery] enabled = false` disables it.
- With a daemon running, the daemon is the only writer of `config.toml`: CLI config commands send the change to the daemon, which validates, writes atomically and applies it under one lock. A refused or interrupted CLI change never reaches the file; a client killed mid-request may still complete on the daemon. Before the first successful rebuild, additions are accepted and removals/changes are refused. Config reload validates the whole file and applies it atomically or rejects it leaving the current configuration untouched; it reads the file and applies the snapshot under the same config file lock as real config writes and test bookkeeping, so memory always matches the file after a successful reload. One lock order applies: daemon `reload_lock` and the attempt lock may be held outside the config file lock, never acquired while holding it. External edits of the file followed by `POST /config/reload` still work. Added profiles and consoles appear; removing or changing a profile/console in use, or the library while any console uses it, is refused with `409 config_in_use`. While a console operation is in progress, additions are still accepted and removals/changes are refused with `409 config_in_use` (busy).

## Limits

- Request body: at most `65536` bytes (`413 body_too_large`).
- Daemon startup reads the config under the same cross-process config lock used by config writers; if the lock is still held after 3 s it logs `waiting for config lock ...` to stderr and it fails with a clear timeout after 30 s instead of hanging forever.
- Reading a request (headers and body): `5` seconds (`408 request_timeout`). Operation time is not bounded by this timeout.
- Concurrent connections per socket: `64`; connections above the limit are dropped.
- Concurrent requests per slot socket: `2`; excess slot requests wait asynchronously (no CPU/blocking thread) so one console cannot take a disproportionate share of CPU. Admin and other slots are unaffected. On the game detail and image routes the permit is owned by the blocking work itself and stays attached to the response body until it is sent or dropped, so a disconnect never releases it while the work still runs.
- Concurrent game detail/image work: `2` per slot, each reading at most `10 MB` per image; excess requests wait asynchronously, never fail. Image responses are sent in 64 KiB chunks, a client that stops reading is dropped after `5` seconds without write progress, and a response unfinished after `30` seconds total is dropped too, so image bytes held in memory stay bounded at `8 × 2 × 10 MB = 160 MB` worst case plus one chunk/response overhead whatever clients do. There is no daemon-wide permit: each slot can only delay its own image/detail requests, while the admin socket and other slots stay responsive.
- Background recheck inspect/status commands: `5` seconds each; the game-list cache is revalidated at most every `2` seconds and expires after at most `30` seconds.
- Per-client event queue: `16` events; a slow client that fills it is dropped without blocking other clients or requests.
- Closing a game: the image gets `--timeout 10` for the game process wait and itself bounds closing the source's client at `60` s from the first shutdown request before TERM/KILL escalation (for example while it is saving to the cloud). The daemon's client-side `close-game` command limit is `90` s (10 + 60 + 20 margin, `DEFAULT_CLOSE_GAME_COMMAND_TIMEOUT_SECS`) so `ocd` never kills the helper while the client closes; a player close asked while the client is already closing waits for the image's `ended` report with the same bounded limit, also consulting the helper status once per second so a lost report ends within a few seconds of the truth, and returns `504 runtime_timeout` if the game really stays closing. Ordinary profile stop/pick/switch and container stop join the same shared close and wait for its own 60 s deadline without restarting it (no ordinary path cuts it short); an explicit `oc-profile stop --timeout <s>` stays forced. Timeouts are layered from named constants: image client close `60` + escalation `6` < `oc-profile stop` default `70` < helper lock wait `80` < root-entrypoint stop outer bound `90` < ocd profile stop/release/switch exec limit `100` < `podman stop -t 105` < console stop command limit `115` (`DEFAULT_COMMAND_TIMEOUT_SECS`). The launcher budgets `100` s for close-game and `130` s for release, so ocd's release answer stays within `120` s. Stopping one console never blocks other consoles or read routes (per-console locks and the blocking pool). These waits run in the blocking pool. Tests can lower the close-game limit with the debug-only `OCD_CLOSE_GAME_TIMEOUT_MS` override.
- WebSocket messages and frames: at most `1024` bytes each. A client that sends more is closed; clients sending partial frames stay bounded by the 1024-byte frame limit, so total memory is bounded even with 64 clients sending partial frames.
- The numeric limits above, the slow recheck interval (`OCD_RECHECK_INTERVAL_MS`, where a short value also shortens the initial `Unknown` retry), the background recheck command timeout (`OCD_BACKGROUND_TIMEOUT_MS`), the response write timeout (`OCD_WRITE_TIMEOUT_MS`), the total response deadline (`OCD_RESPONSE_DEADLINE_MS`), the games cache TTL/max age (`OCD_GAMES_CACHE_TTL_MS`, `OCD_GAMES_CACHE_MAX_AGE_MS`) and the events restart backoff (`OCD_EVENTS_BACKOFF_MS`) can be lowered through test overrides only in debug builds (see `docs/CONFIG.md`); release binaries ignore those overrides.
- Sunshine answers `POST /api/pin` within its `ping_timeout` (10 s by default); the daemon waits up to 30 s for that answer, and each pairing/unpairing operation has a 60 s overall deadline. Pairing routes run in the blocking pool without taking the console operation gate, so a pairing in progress never blocks other routes, consoles or console stop; stopping or replacing the console during pairing is re-checked before every step and ends without sending further credentials (`409 console_not_running`); `502 sunshine_unavailable` is for a live console whose Sunshine does not answer. Other Sunshine calls and duplicate cleanup use a 5 s timeout and device confirmation polls for up to 2 s; session-folder file reads are non-blocking, refuse symlinked components and non-regular files, require the daemon user as owner, and cap password at 256 B, the pinned public certificate at 64 KiB and `sunshine_state.json` at 4 MiB. Tests lower timeouts through debug-only `OCD_PAIRING_TIMEOUT_MS`, `OCD_PAIRING_REQUEST_TIMEOUT_MS`, `OCD_PAIRING_CONFIRM_TIMEOUT_MS` and `OCD_PAIRING_OPERATION_TIMEOUT_MS` overrides.

## Error shape

Every error response has the same shape:

```json
{"error":{"code":"profile_in_use","message":"profile 'a' is in use by console 1"}}
```

`code` is stable and machine-readable; `message` is a human message. On a slot socket, messages never contain profile homes, host paths, other consoles' internals or podman output; an in-use profile says `en uso en <console name>` (for example `en uso en TV comedor`). Pairing errors after the PIN was accepted add the top-level pairing outcome fields documented for `POST /consoles/{n}/pairing/pin` alongside `error`; clients that only read `error` are unaffected.

| HTTP | Codes |
| --- | --- |
| 400 | `bad_request`, `invalid_json`, `invalid_config`, `invalid_console_index`, `invalid_game_source`, `invalid_game_id`, `invalid_pin`, `invalid_client_name`, `invalid_pairing_request`, `invalid_replace`, `invalid_device_id` |
| 404 | `not_found`, `console_not_found`, `profile_not_found`, `saves_not_found`, `game_not_found`, `image_not_found`, `pairing_request_not_found`, `device_not_found` |
| 405 | `method_not_allowed` |
| 408 | `request_timeout` |
| 409 | `console_busy`, `console_has_session`, `console_not_active`, `console_not_running`, `console_already_running`, `console_not_unknown`, `console_pending`, `profile_in_use`, `profile_may_be_in_use`, `profile_home_missing`, `profile_not_mounted`, `library_in_use`, `launch_requires_active`, `game_running`, `game_not_available`, `game_not_ready`, `game_not_pending`, `test_not_started`, `test_in_progress`, `no_game`, `game_mismatch`, `contract_mismatch`, `update_not_available`, `stale_operation`, `rebuild_already_done`, `config_in_use`, `port_busy`, `path_overlap`, `container_conflict`, `invalid_saves_path`, `saves_already_present`, `game_running_on_pc`, `legacy_profile_layer`, `helper_usage_or_state`, `helper_profile_not_mounted`, `no_pairing_request`, `multiple_pairing_requests`, `pin_rejected`, `pairing_busy`, `console_has_device` |
| 413 | `body_too_large` |
| 507 | `insufficient_space` |
| 500 | `internal_error`, `config_write_failed`, `helper_setup_failed`, `helper_stray_state`, `helper_unexpected_exit`, `invalid_port_block`, `port_probe_failed`, `invalid_mount_path`, `subgid_invalid`, `io_error`, `user_lookup_failed`, `container_not_removed`, `stop_unconfirmed` |
| 502 | `podman_failed`, `podman_unexpected_output`, `invalid_helper_status`, `console_not_ready`, `sunshine_unavailable`, `sunshine_auth_failed`, `sunshine_unexpected_response`, `sunshine_bad_response`, `pairing_not_confirmed`, `pairing_duplicate_cleanup_failed`, `sunshine_state_unavailable`, `sunshine_certificate_mismatch` |
| 503 | `daemon_not_ready`, `podman_unavailable`, `library_unavailable`, `host_setup_missing`, `host_group_missing`, `image_missing`, `image_contract_mismatch`, `container_start_pending`, `socket_error`, `sunshine_credentials_unavailable`, `sunshine_certificate_unavailable` |
| 504 | `runtime_timeout`, `pairing_timeout` |

Mapping lives in one place (`crates/ocd/src/api.rs`); adding a variant to `OrchestratorError`, `RegistryError`, `PairingError` or `RuntimeError` fails to compile until it has a code and status.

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
// Session while a launched game is tracked (name, stage, progress and attention are optional)
{"state":"active","profile":"a","access":"play",
 "game":{"source":"steam","id":"332310","name":"LEGO Worlds","state":"opening",
         "stage":"launching","progress":45,"attention":true}}
```

- Profile `state`: `free`, `in_use`, `conflict`, `unknown`. `message` is present when relevant; in-use text is always `en uso en <console display name>`. A profile reserved by a saves import is shown as `in_use` with message `importing saves` (no console fields) and is unavailable to picks and other imports.
- Session `state`: `idle`, `starting`, `active`, `switching`, `stopping`, `stop_failed`, `start_failed`, `blocked`, `unknown`. `access` is `play` or `update`.
- Session `game` (optional, absent when no game was launched or after it ended): `source`, `id`, optional `name`, `state` `opening` | `running` | `closing`, optional `stage` and `progress`, and optional `attention: true` (present only while the source's own rules say it needs an answer from the player: for Steam, a launch-log step waiting for the user that is not answered at once, reported after a short delay so a self-answering step does not flash the source window; steps that only take time do not raise it and neither fail nor end the opening). It is source-neutral (`source` + `id`); `steam` and `local` are the supported sources. Local games run Proton directly in the profile without a Steam client.
  - `stage` is one of `starting_client`, `updating_client`, `signing_in`, `syncing`, `installing`, `preparing_graphics`, `preparing_prefix`, `launching`, `closing_game`, `closing_client`; unknown or wrong-typed values are absent. `preparing_prefix` is set by `ocd` while a profile's own prefix for a prefix-installed local game is being seeded on the host (it is not sent by the source). `progress` is an integer `0..=100` and is present only with a stage; out-of-range, wrong-typed or missing-stage progress is absent. Stages come from the source (`POST /session/game-state` or the helper status after a daemon restart), except `preparing_prefix` which `ocd` sets while seeding a prefix, and may repeat or go backwards. A local game has no source client and reports no client stage.
  - `opening` starts when `launch` is accepted and never turns into a failure by time alone (cold Steam, updates and dialogs can take minutes); it fails only when the source or launch is known to have ended before the game ran: for Steam, a launch-log `LaunchApp failed with AppError_*` (or `changed task to Failed`) line newer than the launch request, for the same appid and latest action; for a local game, its launch session ending before the game process appears. Steam's `Install=1` helper runs (an `Install=1` argument before the first `--`) are never the game and never its end. A failed report carries a short source-neutral `message` (`the game could not be opened`), never host paths or source error text. A failed opening keeps reason `failed` even though the source client is closed after it.
  - `running` is reported by the image when the game processes are seen. The source's client lives only while its game lives: it opens with the game and closes when the game ends.
  - `closing` is set while a game ends. When the game ends by itself, the image reports `closing` + `closing_client` without a player request and reports `ended` only once the client is gone; `ocd` ends it with reason `exited`. For a close asked by the player, a profile release/pick/switch, console stop or a cancelled opening, the image reports `closing` + `closing_game`, `closing` + `closing_client` and then `ended`, and its `close-game` command answers only after the client is gone; `ocd` ends it with reason `closed`. While `closing`, the game stays in the session and another launch returns `409 game_running` until `ended`. Asking to close while the client is already closing neither fails, nor signals the source twice, nor turns a finished natural exit into an error: it waits for `ended` (and polls the helper status so a lost report still ends within a few seconds) and ends with reason `closed`. A state change without a stage clears the previous stage; a repeated report with the same state and a new stage/progress updates and publishes one `game` event, while an identical report publishes nothing.
  - Cancelling an `opening` as far as the source allows ends it for the player with end reason `closed` once the client is gone, while the image keeps an on-disk guard that closes a late start unseen; that guard ends after 5 minutes or as soon as any other game runs, whichever is first.
  - The state is stored in the console and restored by `ocd` after a daemon restart, including `attention` and the optional `stage`/`progress` from the helper status; the launcher can restart freely because it reads the slot API.
- Console:

```json
{"index":1,"name":"TV comedor","port":28989,"running":true,
 "session":{"state":"active","profile":"a","access":"play"}}
```

- Game: `{"source":"steam","id":"332310","name":"LEGO Worlds","fully_installed":true,"state":"ready","reason":null}`. Games are identified by `source` + `id`; other sources fit later. `state` is explicit and additive: `"ready"`, `"pending"` or `"unavailable"`, with a human-readable `reason` when pending (last failed test) or unavailable (for example a local folder that is missing, swapped for a symlink, overlaps HOME/profile/data/config/library/runtime/system paths, an invalid hand-edited `[[games]]` entry, or a detected shortcut that fails strict validation). Admin listings include ready, pending, unavailable and detected-but-unconfirmed local games; slot listings only include ready games. Admin local game entries also carry `dir` (absolute folder), `exe` (relative executable) and `proton` when known (for configured games without a stored proton this is the effective PC default resolved from the host); configured local games always carry `args` (array, possibly empty), `no_conhost` (boolean), additive `proton_default` (boolean, `true` when no proton is stored so the PC default is used, `false` when a Proton is pinned) and additive `prefix_installed` (`true` only when the game folder lives strictly inside `steamapps/compatdata/<numeric id>/pfx/drive_c/`; absent otherwise). Detected unconfirmed candidates also carry additive `proton_default` (`false` when the shortcut chose a Proton that resolves to an installed tool; `true` when it has none or names a tool that cannot be resolved, so `proton` is only the PC default resolved from the host and the unresolved-tool reason stays). Detected unconfirmed candidates carry `"detected":true`, `launch_options` (the complete exact Steam launch options string, only JSON-escaped, never truncated or transformed) and, when they are plain Windows-style arguments, `args` (the parsed argument list); options using `%command%` (including leading `NAME=value` environment assignments before it), unbalanced quotes or too many/long arguments omit `args` and say in the reason that they must be filled in by hand. Plain `key=value` arguments such as `+set k=v`, `-ResX=1920` or `ResX=1920` are ordinary arguments. These fields are never present on slot answers. Detail objects carry the same `state`/`reason` fields (and the admin-only local fields on the admin socket). Detected candidates are read-only results of scanning the desktop Steam's non-Steam shortcuts; `ocd` never writes Steam files and never prints or stores a SteamID or account name.
- Status: `{"ready":true,"rebuild_error":null,"version":"0.1.0","recheck_interval_ms":30000,"discovery":<discovery>}`. `discovery` is additive and admin-only (never present on a slot socket):

```json
{"enabled":true,"state":"announced","reason":null,"consoles":[
  {"console":1,"name":"TV comedor","port":28989,"state":"announced",
   "announced_name":"TV comedor","reason":null}
]}
```

  Global discovery `state`: `disabled` (`[discovery] enabled = false`), `idle` (no running consoles), `unavailable` (reason, for example no Avahi/system bus, a D-Bus timeout or no LAN interface), `announcing`, `partial` or `announced`. Per-console `state`: `announcing`, `announced`, `error` or `unavailable`; `announced_name` is the effective DNS-SD name (may differ after an Avahi collision) and `reason` explains a non-announced or retrying entry (an error in one console leaves the others announced).

## Admin API

### `GET /status`

Available while rebuilding: `200` with `ready:false` and a `rebuild_error` string (other routes return `503 daemon_not_ready` until ready). Includes the additive admin-only `discovery` object described under Common objects.

### `GET /profiles`

`200 {"profiles":[<admin profile>, ...]}`. Admin profile entries never include `home` (only the `POST /config/profiles` response returns the home used).

### `POST /profiles/{id}/import-saves`

Admin only (not mounted on slot sockets: `404 not_found` there). Copies the PC's Steam Proton prefix `<library>/compatdata/<appid>` into profile `{id}`'s own `<data dir>/profiles/<id>/lib-upper/compatdata/<appid>`. A fresh profile (no layer, empty `lib-upper`, and missing or empty old `<id>/compatdata`/`<id>/shadercache`) gets the image's `<id>/.steamapps-v2` marker as an empty regular file with mode `0600` owned by the user, durably before `lib-upper` becomes non-empty. Requires the daemon to be ready.

Request: `{"source":"steam","id":"332310","replace":false}` (`{"game":"332310"}` is accepted as an alias for `id`; `replace` defaults to `false`). `source` is `"steam"` (`id` a positive decimal Steam appid) or `"local"` (a configured local game id), else `400 invalid_game_id`/`400 invalid_game_source`. The importing CLI process and its own shell are never treated as the game using the PC prefix even when their working directory is inside it; any other process really using the prefix (environment, cwd, executable or open fds) still blocks the import. For `local` the optional `"from":"/abs/pc/prefix/dir"` overrides the PC prefix explicitly (absolute, no `..`, a real directory containing a real `pfx` directory, read-only); without `from`, `ocd` resolves the PC prefix itself read-only: (a) the Steam prefix whose `steamapps/compatdata/<numeric id>/pfx/drive_c/...` contains the configured game folder, or (b) the prefix of Steam's non-Steam shortcut that matches the configured game by its explicit stored shortcut identity or exact resolved exe + folder, using the shortcut's stored `AppId` under `steamapps/compatdata/<appid>` when present (CRC variants only when the shortcut has no stored appid). A layout prefix and a shortcut prefix are separate candidates when their paths differ; equal paths count once. Only a real directory with a real `pfx` (the same symlink rules as `from`) counts; symlinked prefixes or a prefix without `pfx` are ignored, not followed. An existing candidate that cannot be fully inspected stays a candidate with `size` and `last_used` null. If more than one distinct real candidate exists, the import refuses without guessing: `409 saves_source_ambiguous` with the same top-level `"candidates"` array as the listing (`from`, `origin` `"layout"`/`"shortcut"`, `last_used`, `size`), and the person can send one candidate's `from` explicitly. `from` is rejected for Steam with `400 bad_request`, and a `--from` without `pfx` (or the `pfx` directory itself, or HOME) is refused before anything is written. Local imports copy into `<data dir>/profiles/<id>/lib-upper/local/<game>/compatdata` (the directory Proton uses as `STEAM_COMPAT_DATA_PATH`, containing `pfx`), with the same marker, reservation, copy, replace, free-space and legacy-layer guarantees as Steam. When the configured local game's folder lives inside a Steam prefix, the import copies the prefix including `drive_c/users` saves, skips that game folder and the prefix's Steam client folders (`Program Files/Steam`, `Program Files (x86)/Steam`) and creates a symlink at its place under `pfx/drive_c/` targeting the absolute slot path `/games/<game>`; this is the explicit way to bring the owner's saves, while automatic first-launch seeding never copies `drive_c/users`. If validating that configured game folder errors (for example it disappeared or its path is unsafe), the import fails with `invalid_saves_path` instead of falling back to copying the prefix with the game folder inside. The copy is built under `<data dir>/profiles/<id>/.oc-prefix-tmp/` (outside the slot-visible `lib-upper`) and installed, removed and backed up through directory descriptors with `O_NOFOLLOW` on every component below the profile root. A failed import leaves no partial copy or temporary sibling behind. An empty `compatdata` directory left by a profile pick is not a save: import treats it as absent and succeeds without `--replace`. A local game not in the config is `404 game_not_found`; missing PC data (no real candidate, or only ignored symlinked/no-`pfx` candidates) is `404 saves_not_found`.

```json
// 200
{"profile":"a","imported":{
  "source":"steam","id":"332310","bytes":123456,"files":42,"symlinks":3,
  "skipped":[{"path":"pfx/pipe.fifo","kind":"fifo"}],
  "replaced":true,"backup":"332310.old-1798000000-123456789"
}}
```

- The profile is reserved synchronously for the whole copy: while held it reports `in_use`/`importing saves`, picks and switches to it return `409 profile_in_use` (including `profile_may_be_in_use` fail-closed cases), another import returns `409 profile_in_use`, and config changes/removals/library changes that need the profile are refused. Refusals: `404 profile_not_found`, `409 profile_in_use`/`profile_may_be_in_use`, `404 saves_not_found` (no PC prefix), `409 saves_source_ambiguous` (more than one local PC candidate with data; top-level `candidates`),  `409 game_running_on_pc` (cheap Linux `/proc` check: any same-user process whose `STEAM_COMPAT_DATA_PATH` or `WINEPREFIX` names the PC prefix, or whose command line names it; paths are compared by canonical path and device/inode so symlink and `//` aliases match, and the check runs again immediately before the final swap/rename), `409 saves_already_present` (profile already has `<appid>` and `replace` is false), `409 legacy_profile_layer` (when `.steamapps-v2` is absent: a non-empty `lib-upper`, or a non-empty old `<id>/compatdata`/`<id>/shadercache`, matching the image's `ls -A` rule; empty old directories are not legacy, and with the marker present old directories are ignored; refused before writing anything and never blessed by creating the marker), `409 invalid_saves_path` (symlink or non-directory in the source/destination path, including a marker that is a symlink or not a regular file), `507 insufficient_space` (checked before creating the temporary copy). A second import of the same profile is refused with `409 profile_in_use` (message that the profile is already being imported).
- With `replace: true` the existing prefix (directory, file or symlink itself, never its target) is moved to a timestamped sibling `<appid>.old-<timestamp>` in the same directory (`lib-upper/compatdata`); old data is never deleted. The copied tree is synced before it can replace the old prefix, the swap marker (`.oc-import-<appid>.swap`) is written and fsynced with its directory before the exchange, and every exchange/rename is followed by a directory fsync. The marker records the old prefix inode and the staged new copy inode; device numbers are ignored because they can change across a reboot on btrfs, while inodes survive it. `RENAME_EXCHANGE` keeps the final prefix present atomically; if a crash leaves the old prefix under the temporary sibling, the next import moves it to its backup name. A temp is deleted only with positive proof that its inode is the recorded new inode (different from the old inode) while the final or restored backup is the recorded old inode; previous-format markers without the new inode and every other combination preserve the temp as `<appid>.old-<timestamp>` instead (this also covers symlink/file entries and ambiguous inode matches such as nested subvolume roots). Temps are created with a `-new-` name under the hidden profile temp root and only a complete copy is staged as a `-ready-` sibling in the destination before an exchange, so a leftover `-new-` sibling is provably an unfinished copy and is removed (even if the next import refuses `saves_already_present`), and stale hidden temps are cleaned before the free-space check. When the swap marker is missing, empty, truncated or invalid, an ambiguous sibling (ready, legacy or any other `.oc-import-<appid>-...`) may be the only copy of the old prefix after an exchange and is preserved as `<appid>.old-<timestamp>` instead of deleted. A failed copy leaves the old prefix untouched.
- The PC side is read-only and stays byte-identical. Reflinks are attempted (`FICLONE`), falling back to a plain copy. Modes, mtimes (nanoseconds) and directory times are preserved; symlinks are recreated as symlinks without following their targets (never following `/` or home links). FIFOs, sockets and devices are skipped and reported in `skipped` (`kind`: `fifo`, `socket`, `device`, `unknown`). The copy runs in a blocking worker: other routes and consoles stay responsive, the HTTP response is sent when the copy finishes, and a disconnected client does not cancel it (reservation is released when the worker finishes or the daemon exits).
- The CLI `ocd profile import-saves` prints `importing saves ...` before waiting, uses no client read timeout (copies may take minutes), reports skipped entries on stderr and never falls back to a local copy without a daemon.
- This copies Proton prefixes only (Steam: `<library>/compatdata/<appid>`; local: the resolved PC prefix, or the explicit `--from <prefix dir>`); native Linux games keep saves in the profile HOME (not copied) and Steam Cloud games may sync by themselves. `ocd profile import-saves <profile> local <game>` works without `--from` (the CLI sends no `from` and the daemon resolves it or reports `saves_source_ambiguous`); `--from` keeps working.

### `GET /profiles/{id}/saves`

Admin only (not on slot sockets). Lists the installed Steam games, the configured local games, plus any game with profile prefix data, with profile prefix size and PC import availability.

```json
// 200
{"profile":"a","games":[
  {"name":"LEGO Worlds","source":"steam","id":"332310","size":1234,"in_profile":true,"pc_has_data":true},
  {"name":"Other Game","source":"steam","id":"400","size":0,"in_profile":false,"pc_has_data":false},
  {"name":"LEGO Party","source":"local","id":"lego-party","size":0,"in_profile":false,"pc_has_data":true,"pc_status":"found","pc_candidates":[{"from":"/home/x/.local/share/Steam/steamapps/compatdata/4321","origin":"layout","last_used":1767000000,"size":12345}]}
]}
```

- `size` is the profile's `lib-upper/compatdata/<appid>` regular-file bytes for Steam or `<profile>/lib-upper/local/<id>/compatdata` for local games (symlinks are never followed). `in_profile` is true when that directory exists; `pc_has_data` is true for Steam when the PC's `compatdata/<appid>` is a real directory available to import, and for a configured local game when `ocd` resolved at least one real PC prefix candidate (layout prefix or matching Steam non-Steam shortcut; no data, a symlinked prefix, or a prefix without `pfx` gives `false`). Local entries also carry the additive admin-only `pc_status` (`"found"`, `"ambiguous"` or `"none"`) and `pc_candidates` (empty for `none`): each candidate has `from` (absolute prefix directory), `origin` (`"layout"` or `"shortcut"`), `last_used` (Unix seconds of the newest regular file under `pfx/drive_c/users`, excluding temporary/cache paths Proton rewrites on updates, or `null` when there is none) and `size` (regular-file bytes that an import would consider, excluding the game folder/Steam client folders as the import does, or `null` when the candidate could not be fully inspected). These additive fields are never present for Steam entries and are never on slot sockets (slot gives `404 not_found` for the saves routes). Ambiguous means more than one distinct candidate exists (including one that could not be fully inspected); `ocd` never picks silently and the app lists them by last modified date and size. A legacy daemon without these fields keeps the old behaviour (local `pc_has_data:false`, explicit `from`). Games with profile data but no installed manifest appear with `Steam app <appid>` or `Local game <id>` as name; configured local games appear with `source: "local"`. A fresh profile (no layer, empty `lib-upper` and missing or empty old `<id>/compatdata`/`<id>/shadercache`) lists normally and is read-only (it creates no marker or directories). A legacy layer (non-empty `lib-upper`, or non-empty old `<id>/compatdata`/`<id>/shadercache`, without `.steamapps-v2`) is refused with `409 legacy_profile_layer` rather than reporting misleading data, matching the image; empty old directories are not legacy, and with the marker present old directories are ignored. A symlink/non-regular marker is `409 invalid_saves_path`. `ocd` never creates or deletes the old `<id>/compatdata` and `<id>/shadercache` directories. `404 profile_not_found` for an unknown profile. `ocd profile saves <profile>` uses this route with a running daemon and computes the same listing locally from config/data dirs when no daemon is running.

### `GET /consoles`

`200 {"consoles":[<console>, ...]}` ordered by index. Each console includes the additive `restart_required` object and additive `image_outdated` boolean, also sent in admin state/snapshot event consoles:

```json
{"index":1,"name":"TV comedor","port":28989,"running":true,"session":{"state":"idle"},
 "restart_required":{"profiles":["new-profile"],"games":["new-game"]},
 "image_outdated":false}
```

`restart_required.profiles` lists configured profile ids the running console cannot use until it is restarted: profiles with an existing home added after it started, profiles not mounted at start whose home now exists (for example a home that was missing at start and later appeared), and mounted profiles whose configured home path changed. A profile whose current home is missing is never listed because restarting cannot mount it either; picking it returns `409 profile_home_missing` (also when it was not mounted at start), while a mounted profile whose home disappeared also returns `profile_home_missing`. A symlinked home whose link target is repointed without changing the configured path is not detected as a home change. `restart_required.games` lists configured local game ids whose live state is `ready` and that the running console cannot use until restarted: ready games added after start and mounted games whose launch definition changed (for example exe, args, Proton or PC default Proton changed). Removed entries, pending games and unavailable games never appear. The field is computed from the container labels and host-only start metadata, so a daemon that restarts and re-adopts a running console still reports it. It is always present on admin console objects (empty arrays when nothing is pending) and is never present on slot responses, which keep exposing only their existing slot data and no host paths. `image_outdated` is `true` for a running console whose container image contract label does not match this `ocd` (for example a console still running the old contract-4 image after an upgrade) and `false` otherwise; it is admin-only and the desktop card tells the person to update or rebuild the image on the PC and restart the console. Launching a prefix-installed local game that would need seeding on such a console is refused with `409 contract_mismatch` before any prefix copy is created; ordinary games and prefix games whose profile prefix already exists keep working as before.

### `POST /consoles/{n}/start`

`200 {"console":1,"running":true,"warnings":[]}`. Rechecks the console port block before starting. `warnings` lists local games skipped at start because they are no longer available (folder missing/symlink-swapped/overlapping, Proton tool missing, invalid hand-edited entry); a bad game never stops the console from starting. Before running, the image's `open-console.contract` label is inspected and must equal the daemon's contract (`5`); a missing or different label fails with `503 image_contract_mismatch` and a message saying to rebuild the image (and install matching `ocd` when the image is newer).

### `POST /consoles/{n}/stop`

`200 {"console":1,"running":false}`. Releases any session; a failed stop keeps the reservation held (`stop_unconfirmed`/`container_not_removed`). `podman stop` is given a 105-second grace period (`-t 105`) so the image can join the shared client close, finish its own bounded stop (root entrypoint outer bound 90 s) and stop Steam and the session gracefully; the daemon's console stop command timeout (115 s default) is larger instead of killing the stop midway, and the post-stop wait is 60 s. If the daemon dies while a stop (or `rm -f`, `run`, `exec pick/stop`) is in progress, that child is left to finish on its own (bounded by its `-t`/helper timeout) so the container is not stuck in `stopping`; a new daemon started meanwhile rebuilds from its labels/status, treats `stopping` as `Unknown` holding profiles until the container is gone, and adopts a late labelled container by name on start/stop. Short-lived reads, `exec status`, `exec launch` and the events stream are killed with the daemon.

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

`200 {"games":[<game>, ...]}` from the configured providers (`steam` and `local`). On the admin socket, local detection (`oc-steam`) also reads the desktop Steam's `userdata/*/config/shortcuts.vdf` and `config/config.vdf` `CompatToolMapping` read-only on request: Windows `.exe` shortcuts not already configured (same shortcut identity, or the shortcut a configured game came from even after its id, name, arguments or exe was edited on confirm) appear as pending (or unavailable with a reason) with deterministic ids, and non-Windows/unmappable shortcuts are left out. A shortcut identity is the resolved executable plus its folder plus the exact launch options string trimmed only at its ends; display names are not part of identity, so copies in several Steam accounts (same exe, folder and options) count once whatever their names, while shortcuts differing only in launch options (for example emulator ROMs on one executable, or `"Game  II.iso"` versus `"Game II.iso"`) are separate candidates with distinct stable ids. Signed stored shortcut appids are matched to unsigned `CompatToolMapping` keys; internal tool names resolve through each tool's own `compatibilitytool.vdf`/`toolmanifest.vdf`, and Steam's own names (`proton_experimental`, `proton-stable`/`proton_stable`, `proton_hotfix`/`proton-hotfix`, `proton_<version>`) map only to installed tools: `proton_hotfix` resolves only to an installed `Proton Hotfix`, never silently to another Proton, and unhandled aliases such as `proton_next`/`proton_beta` are not guessed. An unresolved mapping never guesses a nonexistent or different tool: the game stays pending with the PC default Proton and a reason saying so, and reports `proton_default:true`. Detected entries report `proton_default:false` only when the shortcut's own chosen Proton resolved to an installed tool; otherwise `proton_default:true` because `proton` only shows the PC default. Launch options are parsed as Windows-style plain arguments into `args` when representable (quotes preserve internal spaces and backslashes; plain `key=value` arguments after the first token such as `+set k=v`, `-ResX=1920` or `ResX=1920` are ordinary arguments; `%command%` including leading environment assignments before it, unbalanced quotes or unrepresentable sizes leave `args` absent and the reason says they will not be carried and to fill them in by hand), while `launch_options` always carries the complete exact string up to the 16 KiB bound; larger options make the entry `unavailable` with a clear reason instead of a silent cut. Confirm linking is explicit, never guessed: a confirmed game is linked only when the confirmed id is the detected entry's id, an explicit `from` names it, the game already had a link (which is kept across edits until removal or another `from`), or one exact identity match has the same resolved exe, folder and parsed launch options equal to the args. Unknown or already-linked `from` is refused with a clear reason; removing a game unhides its shortcut. With no link nothing is hidden: both entries are listed and confirm returns a hint naming detected shortcuts in the same folder and complete confirm commands for linking one with `--from`. One non-UTF-8 shortcut name is skipped without hiding the account's other shortcuts; Unicode direction overrides are stripped from names. Malformed or oversized Steam files (input cap 16 MiB, bounded parser depth/entries/strings) are skipped and never break the listing; Steam account directories are not exposed. `503 library_unavailable` if no provider can be read; on the admin socket the message is the scan error, while the slot socket gets a safe source-neutral message without host paths. When several providers exist, games from working providers are still listed and an error is returned only if every provider fails. Scans are shared: at most one library scan runs at a time for all waiters (admin and slot), and the serialized JSON response is cached next to the scan result and invalidated by cheap metadata stamps of the library directories, `libraryfolders.vdf` and the Steam shortcut/config files, revalidated at most every 2 s, with a maximum cache age of 30 s so an in-place manifest or shortcut edit is eventually seen even when the directory does not change. Cached requests reuse the immutable body bytes without re-cloning values or re-serializing. Waiting is async (never occupies the blocking pool); a disconnected client drops its wait while the shared scan still populates the cache for others. Slot `GET /games` returns only games whose `state` is `ready`; pending, unavailable and detected entries are never listed on a slot socket.

### `POST /games/rescan`

Admin only (not on slot sockets: `404 not_found`). Drops the cached games listing, waits out any in-flight scan and scans again on request (used by `ocd game rescan`). Answers `200 {"games":[<game>, ...]}` in the same shape as admin `GET /games`; Steam shortcut detection runs as part of the scan.

### `GET /games/{source}/{id}`

Returns one game from the current library listing with its optional details. `source` must name a known source (`400 invalid_game_source` otherwise) and `id` must satisfy that source's id rules (`400 invalid_game_id` otherwise; ids are validated before touching the disk). Invalid source/id messages echo at most a short bounded prefix of the input, and a path part that is not valid UTF-8 returns the standard JSON error shape (`400 bad_request`). A valid source/id that is not in the current library listing is `404 game_not_found`, on admin and slot sockets alike.

```json
// 200 (all detail fields are optional and absent when missing)
{"source":"steam","id":"332310","name":"LEGO Worlds","fully_installed":true,
 "state":"ready","reason":null,
 "description":"Construye y explora mundos de ladrillos...",
 "genres":["Adventure","Casual"],"developer":"TT Games",
 "images":{
   "cover":"/games/steam/332310/images/cover",
   "wide":"/games/steam/332310/images/wide",
   "logo":"/games/steam/332310/images/logo"
 }}
```

- `images` is always present and contains only the available kinds (`cover`, `wide`, `logo`). Each URL is relative and works on the same socket that returned it. A game with nothing but a name is a normal answer with `"images":{}` and no text fields.
- Image resolution order per kind: the user's own image at `<data dir>/games/<source>/<id>/{cover,wide,logo}.{jpg,png,webp}` (read-only here; the desktop app will write it later), then the source provider's image, then absent. The first usable regular file wins.
- The Steam provider reads the configured Steam root's `appcache/librarycache/<appid>/` read-only: `library_600x900.jpg` = cover, `library_hero.jpg` = wide, `logo.png` = logo; the same files inside hash-named subdirectories of `<appid>/` are also accepted (direct files preferred). `header.jpg` is not used as a cover because its 460x215 landscape aspect does not fit the portrait cover slot.
- Image file security: source/id are validated first; components are opened with `openat`/`O_NOFOLLOW` so neither intermediate directories nor the final file can escape the allowed roots through symlinks; only regular files up to 10 MB are read; the media type is decided from file content (JPEG, PNG, WebP), never the extension. Invalid, oversized, wrong-type or symlinked candidates are treated as absent and the next candidate in order is tried. No host path appears in any answer or error.
- Text details are optional and fetched only by the daemon in the background, never delaying this answer; see `[details]` in `docs/CONFIG.md`. When new details arrive, all connected event clients receive a `game_details` event naming `source` and `id`. Details are stored at `<data dir>/details/<source>/<id>.json` with `language` and `fetched_at` date. Text is treated as untrusted: HTML tags/scripts/styles are stripped, character entities are decoded once, control whitespace is normalized, invisible direction/format characters (U+200B, U+200E/U+200F, U+202A-U+202E, U+2060-U+2069, U+FEFF; U+200C/U+200D joining characters are kept) are removed, and lengths are bounded (description 2000 chars, up to 16 genres of 64 chars, developer 256 chars). Stored records are cleaned and bounded again when read. The provider's online answer is accepted only when keyed by the requested game id. Queued background fetches re-read the reloaded settings after taking the fetch permit and are dropped when `online = false` or the language no longer matches. Offline, disabled (`online = false`) or failed fetches simply leave the text fields absent; images and the rest of the API keep working.

### `GET /games/{source}/{id}/images/{cover|wide|logo}`

Returns the resolved image bytes with the detected `Content-Type` (`image/jpeg`, `image/png` or `image/webp`), an `ETag` computed from the bytes and `Cache-Control: no-cache`. If `If-None-Match` matches the ETag the answer is `304` with the ETag and no body. The URL is fixed per kind; the ETag changes whenever the selected image bytes change. Missing, invalid, oversized, wrong-type or symlinked candidates yield `404 image_not_found`. Only games in the current library listing are served (even on a slot socket).

### `POST /consoles/{n}/launch`

Request: `{"source":"steam","id":"332310"}` or `{"source":"local","id":"graveyard-keeper"}`. Requires an active profile. On success the session `game` becomes `opening`. For a local game inside a Steam prefix whose active profile has no prefix yet, the request refuses with `409 contract_mismatch` if the running console container has an old/incompatible contract (before any prefix is created), validates the PC prefix (refusing `409 game_running_on_pc` if it is in use, `507 insufficient_space` if it does not fit), sets `game` to `opening` with `stage:"preparing_prefix"` and returns promptly; a daemon-owned blocking task then seeds the profile's prefix atomically in a private temp under `<data dir>/profiles/<profile>/.oc-prefix-tmp/` outside the slot-visible `lib-upper` (registry and runtimes, skipping the game folder, the prefix's Steam client folders and `drive_c/users`, linking the game folder to `/games/<id>`) and completes the launch, or clears the game with `failed` if the copy fails. There is exactly one in-flight seed per profile and game: a relaunch waits/joins and launches, close/release/switch/stop cancel and wait for the copy before the profile can be reused, and a failed release/switch/stop restores the opening game with its job still behind it. An existing non-empty profile prefix is never overwritten and launches normally. A local game must be configured, ready and its folder mounted in this console (mounts are fixed at console start); a configured local game in `pending` or `unavailable` state is refused with `409 game_not_ready` (on the slot socket the message is safe and path-free: `the game is pending confirmation on the PC`, or `the game is not ready to launch: <safe reason>` for an unavailable entry such as a missing folder/executable or Proton tool), and a ready game that was added after the console started is `409 game_not_available`, saying to restart the console (`404 game_not_found` when not configured). When the console's local-game launch metadata carries a `definition` fingerprint it must match the current game definition; metadata written by an older daemon without that field still lets a ready game launch as before (test launches still require the fingerprint). Metadata that is unreadable, symlinked, not a regular file, or larger than the 64 KiB read limit refuses the launch with a clear reason instead of silently skipping the definition check. Admin tests of pending games use the separate admin-only test-launch route below, never this normal launch route. A local start is tracked by the processes that launch started (`source` adapter rule): the configured executable path inside `/games/<id>` or anything under that game folder, excluding Wine's own programs identified by full Windows/Proton paths (never bare names such as `start.exe`, and `rundll32.exe` does not keep a game running); never an unrelated Steam or an unrelated newer profile process, and a failed opening is tied to this launch's own session/process tree. A start failure before the game ran reports `failed` with `the game could not be opened`. The optional per-game `no_conhost` setting adds `conhost.exe=d` only for that game; conhost is not disabled by default and ending a game never depends on it. Launching the same source/id again while it is `opening` or `running` keeps the existing behaviour (the launch request is sent again); while a running game is `closing`, any launch (same or different game) is refused with `409 game_running`, naming the open game; launching a different game while one is `opening`, `running` or `closing` is also `409 game_running`. After a cancelled opening the game is absent, so launching the same game again is a new opening. If the source refuses or fails before the game ever ran, the game is cleared and a `game_ended` event with reason `failed` and a short safe message is published. A slot launch of a ready game whose launch metadata is oversized/unreadable or whose mounted definition does not match receives the same safe reason as the admin API (`game_not_available`), without host paths.

```json
// 200
{"console":1,"launched":{"source":"steam","id":"332310"}}
// 409 when no profile is active
{"error":{"code":"launch_requires_active","message":"console 1 has no active profile; pick one first"}}
// 409 when another game is already open
{"error":{"code":"game_running","message":"game steam:332310 is already running; close it first"}}
```

### `POST /consoles/{n}/close-game`

Admin equivalent of the slot `POST /session/close-game`. Ends the launched game and, with it, the source's client (Steam closes completely when its game ends, S14/T11): `oc-profile close-game` asks each game process to end once, waits a bounded time (10 s by default; children it starts meanwhile are included) and then forces it; it then closes the source client within a 60 s bound and only answers after the client is gone. The profile and the console stay; no background source is ever started on a profile pick. While the game is `opening` it cancels the opening as far as the source allows: the image reports `closing` + `closing_game`, `closing` + `closing_client` and `ended` before its command returns, so the game leaves the session with end reason `closed` once the client is gone, and the image keeps an on-disk guard that closes a late start unseen. Asking to close while the game is already `closing` (for example after a natural end) neither fails nor signals twice: it waits for `ended` (also consulting the helper status once per second so a lost report still ends within a few seconds of the truth) and answers `closed`; `ocd`'s wait is bounded by the same 90 s close-game limit (`504 runtime_timeout`). A close just after the game ended returns `409 no_game` (never an internal helper state error).

```json
// 200 (outcome: closed | cancel_requested)
{"console":1,"source":"steam","id":"332310","outcome":"closed",
 "message":"the game was closed"}
// 200 while opening, when the source already received the request
{"console":1,"source":"steam","id":"332310","outcome":"cancel_requested",
 "message":"the launch request was cancelled as far as the source allows; the game may still start and will be closed if it does"}
// 409 with no game (including just after the game ended)
{"error":{"code":"no_game","message":"console 1 has no game to close"}}
```

- `closed`: the running game's process(es) ended after the request. `cancel_requested`: the opening was cancelled as far as the source allows and ended at once for the player; if the source starts it late, the watcher guard closes it unseen. These are the only outcomes.
- While a close operation is in flight, another operation on the console (including a second close) is `409 console_busy` until it ends. A `closing` state restored after a daemon restart (with its `stage`/`progress` when the helper status has them) is waited on until the image's `ended` report or the helper status shows the game gone (bounded by the close-game limit), after which the next close call is `409 no_game`.
- Profile release (`DELETE /consoles/{n}/profile`), profile pick/switch and console stop keep working in every game state (`opening`, `running`, `closing`) while the source client closes: they are bounded by their own timeouts, never deadlock with the client close and end cleanly, clearing the game with end reason `closed`. The end event is published once when the game leaves the session. Long waits never block other consoles' routes or read routes.

### `POST /consoles/{n}/games/{id}/test`

Admin only (not on slot sockets: `404 not_found`). Test-launches one pending local game on a running console through the existing local launch path, picking the profile named by the caller only when the console is idle. Request `{"profile":"a"}` (`{"id":"a"}` is accepted as an alias). If the pending game is installed inside a Steam prefix and the profile has no prefix for it yet, the daemon seeds that prefix before sending the launch; the request waits for the daemon-owned seed task (like an import), the session game is `opening` with stage `preparing_prefix`, and `test_launched` is only recorded after the real launch succeeds. Prefix-in-use (`409 game_running_on_pc`) and free-space (`507 insufficient_space`) refusals leave the config, attempt state and profile untouched. All conditions are checked before changing anything: the console must be running; the game must exist, be `pending` and available, be mounted in that console with the same definition it was mounted with at console start (pending games are mounted at console start like ready games; a game confirmed after the console started, or its definition changed while the daemon was stopped, needs a console restart); no other game may be open; the requested profile must be mounted/usable and free, and if the console is active it must already be using that same profile (a different active profile is refused with `409 profile_in_use` and is never switched or closed). A second concurrent test launch for the same game is refused with `409 test_in_progress`. A test is an explicit daemon-owned attempt with two phases: `starting` (in memory only, recorded before the pick) and `launched` (only after the launch succeeds, only if that same attempt identity is still current and not failed; its marker and definition fingerprint are persisted as `test_launched`). The whole precheck+pick+launch+record sequence runs in a task owned by the daemon, so a client disconnecting during the pick or launch never skips recording or cleanup. Marker and reason writes are bookkeeping serialized with real config writes by the config file lock, never gated by console operations: another console starting/stopping/busy never refuses or delays them. If the bookkeeping write fails (for example a disk error), the attempt is not approvable and the answer says the game opened but the test could not be recorded. A console stop during the launch cancels the attempt with a truthful error; if that stop itself fails, the error says the stop failed (and why) instead of claiming the console is stopping. Any failure at any moment (pick failure, launch error/timeout, a failed/ended report before or after launch returns, cancellation) removes the attempt; an older attempt's completion can never promote or remove a newer one. Only `launched` with the same definition can be approved; `starting` never can, and `test_not_started` says it is still starting. A daemon restart drops every in-memory `starting` attempt; a persisted `launched` marker is reconciled: the game gone (session idle) means an unknown outcome and the marker is cleared asking for a new test, while the game still observed on a console keeps it approvable. A normal success, including the person closing the game normally before approving, stays approvable. `ocd` never treats process lifetime as approval.

```json
// 200
{"console":1,"test_launch":{"source":"local","id":"graveyard-keeper","profile":"a"}}
// 409 when the game is not pending
{"error":{"code":"game_not_pending","message":"game 'ready' is not pending"}}
// 409 when the pending game is unavailable, or not mounted
{"error":{"code":"game_not_ready","message":"game 'x' is unavailable in console 1: ..."}}
{"error":{"code":"game_not_available","message":"game 'x' is not available in console 1; restart the console and try again"}}
```

### `POST /games/local/{id}/test-result`

Admin only (not on slot sockets: `404 not_found`). The separate explicit step that reports whether the test launch worked. Request `{"worked":true}` or `{"worked":false,"reason":"black screen"}` (optionally omit `reason`, which defaults to `the test launch did not work`; `reason` is rejected when `worked` is true). It requires the game to be `pending` and a test attempt in phase `launched`, not failed, matching the current game definition; a `starting` attempt is refused with `409 test_not_started` saying it is still starting, a missing/failed or definition-changed attempt is refused with `409 test_not_started` asking for a new test, and an unknown/ready game with `404`/`409 game_not_pending`; rejected input leaves `config.toml` byte-identical and keeps the attempt. Result reason/state and marker writes are bookkeeping serialized with real config writes but never gated by console operations. Any failure at any moment (pick, launch error/timeout, failed/ended report before or after launch returns, cancellation) removes the attempt so it cannot be approved; a daemon restart with the game gone (session idle) removes it too because the outcome is unknown, while a normal exit or close before approval keeps it. `worked:true` revalidates the game's folder/Proton/host rules (if now invalid, `409 game_not_ready` naming the reason) and sets it `ready`, clearing `reason` and `test_launched`; `worked:false` keeps it `pending` with the stored reason and clears `test_launched`, so another test is required before it can become ready. Either result removes the attempt. The CLI `ocd game test-ok` requires the running daemon; with it stopped it exits 1 with a clear message to start `ocd` (`systemctl --user start ocd.service`) and run the test again if needed, without changing the config.

```json
// 200 worked
{"game":{"id":"graveyard-keeper","name":"Graveyard Keeper","state":"ready","reason":null}}
// 200 failed
{"game":{"id":"graveyard-keeper","name":"Graveyard Keeper","state":"pending","reason":"black screen"}}
```

### Pairing Moonlight devices

Admin only; these routes do not exist on slot sockets (`404 not_found`). The daemon talks **directly** to the running console's Sunshine at `https://127.0.0.1:<base+1>` (Sunshine's web UI port, published on loopback only): it never uses any environment proxy (`ALL_PROXY`, `HTTP_PROXY`, `HTTPS_PROXY`, in any case, are ignored) and never follows redirects. It authenticates with HTTP Basic user `slot` and that console's generated password file (`<data dir>/consoles/<n>/session/sunshine-web-password`, `0600`). Before any credential is sent, the TLS handshake must present exactly the public certificate stored beside it in the console's session folder under `.config/sunshine/credentials/cacert.pem` (public certificate, not the private key): the daemon pins that exact certificate (DER equality plus handshake signature verification) and refuses a missing/unreadable certificate with `503 sunshine_certificate_unavailable` or a different presented certificate with `502 sunshine_certificate_mismatch`, without sending an HTTP request. Only a console that is really `Running` (not pending, unknown, stopped or conflicted, with its Sunshine session ready and the same container epoch/instance) may be driven; the daemon checks it again before every step of a pairing/unpairing and immediately before sending credentials, so a console stopped or replaced mid-operation never sends the password or PIN to whoever holds the port next. Every read of a file in the session folder (password, public certificate, `sunshine_state.json`) opens non-blockingly, rejects any symlink in a component under the session folder, requires a regular file owned by the daemon user, and checks its size limit before reading. The password, PIN, certificates and Sunshine state never appear in logs, errors, events, API answers, process arguments or Debug output; Sunshine state is read only in memory to detect duplicate certificates and is never rewritten while Sunshine runs. Each pairing/unpairing operation is bounded in time (60 s overall by default, in addition to each request's timeout).

Sunshine endpoints used (pinned 2026.914.233613): `GET /api/pin` (`pairings`: `id`, `name`, `address`), `POST /api/pin` (`pin`, `name`, `pairing_id`; answers only when the handshake resolves, allow about 30 s), `GET /api/clients/list` (`named_certs`: `name`, `uuid`, `enabled`), `POST /api/clients/unpair` (`uuid`) and `POST /api/clients/unpair-all`. Requests send `Content-Type: application/json` and no `Origin`/`Referer`, which this Sunshine's CSRF rule allows for non-browser clients. The CLI (`ocd console pair`, `ocd console devices`, `ocd console unpair`) uses these routes; successful commands exit `0` (an incomplete `--replace` exits `1`), daemon/operation errors exit `1` with one `ocd: <message>` line on stderr, and command-line usage errors exit `2`.

#### `GET /consoles/{n}/pairing/requests`

Lists the Moonlight clients waiting for a PIN on console `n`:

```json
// 200
{"console":1,"requests":[{"id":"<32 hex>","name":"deck","address":"192.168.1.50"}]}
```

`requests` is empty when no client has asked yet or the request expired. Refusals: `404 console_not_found`, `409 console_not_running` (console stopped/not live, pending, unknown or conflicted), `503 sunshine_credentials_unavailable` (console's password file missing/unreadable), `503 sunshine_certificate_unavailable` (pinned public certificate missing/unreadable/not a regular file), `502 sunshine_certificate_mismatch` (presented certificate differs from the pinned one; nothing sent), `502 sunshine_unavailable` (connection refused, TLS failure or timeout), `502 sunshine_auth_failed` (401 from Sunshine), `502 sunshine_unexpected_response` / `sunshine_bad_response`.

#### `POST /consoles/{n}/pairing/pin`

Admin only. Submits a PIN for one waiting request:

```json
// Request (name, request and replace optional; pairing_id is an alias for request)
{"pin":"1234","name":"phone","request":"<32 hex>","replace":true}
// 200
{"console":1,"paired":{"name":"phone","uuid":"...","enabled":true},
 "confirmed":true,"previously_paired":true,
 "replaced":[{"name":"phone","uuid":"..."}],
 "remaining":[],"unverified":[]}
```

- Input validation: `pin` must be 4 numeric digits (`400 invalid_pin`, never echoed); `name`, when present, must be 1..128 bytes (`400 invalid_client_name`); `request`, when present, must be 32 hexadecimal characters (`400 invalid_pairing_request`); `replace`, when present, must be the JSON boolean `true` or `false` (`400 invalid_replace`; absent or `false` means no replacement, and any other value including `null` is refused without echoing the PIN). Without `name`, the waiting request's name is used (or `Moonlight` when empty).
- One console has at most one paired device by default. The daemon reads `GET /api/clients/list` before checking waiting requests or posting any PIN; if that read fails it fails closed with the existing Sunshine error (`502 sunshine_unavailable`, `sunshine_bad_response`, `sunshine_auth_failed`, etc., or `503 sunshine_credentials_unavailable`) and never assumes the console is empty. A list containing any record without a valid readable `uuid` (or a non-object entry) fails closed (`502 sunshine_bad_response`) for pairing and listing, with a message saying the console has a device record ocd can't read and that `ocd console unpair <n> --all` clears it; it is never mistaken for an empty console. Unpairing one device whose `uuid` is valid still works even when another record is unreadable (the bad record is ignored for that lookup), and `GET /consoles/{n}/devices` returns the same recovery error naming `ocd console unpair <n> --all`. If the list is not empty and `replace` is not `true`, the request is refused with `409 console_has_device`; the message names every paired device (name and uuid) and says how to replace (`--replace` / `"replace":true`), never the PIN. Existing devices are never unpaired automatically, and a console that already has several devices keeps them all working until an explicit replace. A waiting Moonlight request carries no certificate, so the daemon cannot prove before posting the PIN that it is the same client already paired; re-pairing the same device also requires `replace`.
- No waiting request: `409 no_pairing_request` with a message that Moonlight must show the PIN first; nothing is posted. More than one waiting and no `request`: `409 multiple_pairing_requests`, message lists every waiting request and never guesses. With `request`, an id no longer waiting is `404 pairing_request_not_found` (expired or cancelled; ask Moonlight for a new PIN).
- Sunshine itself answers `POST /api/pin` within its `ping_timeout` (10 s by default) with true/false; the daemon allows up to 30 s for that answer. `{"status":false}` (wrong PIN, expired/cancelled request or failed handshake) is `409 pin_rejected`; no waiting request is `409 no_pairing_request`.
- Once the PIN has been sent and may have been accepted (including a timeout), every answer states exactly what is known: top-level `confirmed` (whether the new device is confirmed in Sunshine's paired-device list), `paired` (the new record, or `null`), `previously_paired`, `replaced` (old devices confirmed removed), `remaining` (old devices confirmed still paired), and `unverified` (old devices whose removal could not be confirmed; one may still be removed shortly after a timeout). These fields are present on both `200` answers and errors after that point; errors keep their status/code and add the same fields alongside `error`. When anything is unverified or unconfirmed, the message names it and points to `ocd console devices <n>`; it never advises unpairing or re-pairing unless that is known to be needed.
  - PIN timeout: `504 pairing_timeout`, `confirmed:false`, `paired:null`, previous devices in `remaining` (untouched), new device may have been recorded late; check `ocd console devices <n>`.
  - Device list unreadable while confirming: the underlying Sunshine error status/code (for example `502 sunshine_bad_response` / `sunshine_unavailable` / `sunshine_unexpected_response`, or `409 console_not_running`), `confirmed:false`, `paired:null`, previous devices in `remaining`; the new device may have been recorded; check devices. It is never reported as a bare Sunshine failure without saying a device may be paired.
  - No new device recorded before the confirmation wait ends: `502 pairing_not_confirmed`, `confirmed:false`, `paired:null`, previous devices in `remaining`; new device may still appear late; check devices.
  - Operation deadline expires while confirming: `504 pairing_timeout` (not `sunshine_unavailable`), `confirmed:false`, `paired:null`, previous devices in `remaining`; new device may have been recorded late; check devices.
  - Sunshine state unreadable after confirmation (to check same-certificate duplicates): `502 sunshine_state_unavailable`, `confirmed:true`, `paired` the new device, no old devices removed (`remaining` holds the previous ones); check devices. No unpair/re-pair advice.
  - `replace:true` after confirming the new device unpairs every previous device and same-certificate duplicate by `uuid` through `POST /api/clients/unpair`; on an empty console `replace:true` simply pairs. The state file is never rewritten while Sunshine runs. An HTTP error on one removal (for example `sunshine_unexpected_response` or `sunshine_auth_failed`) marks that old device provisionally unverified and continues trying the remaining old devices within the same operation deadline; a timeout on a single removal, or a connection error meaning Sunshine is gone (console stopped, `sunshine_unavailable`, missing/mismatched certificate or credentials), stops trying the remaining old devices. Before reading the final device list the daemon checks the console is still running and matches the operation; if the console stopped or was replaced in between, the answer is `409 console_not_running` with what is known. Final device list readable: `replaced` lists old records absent from the list and `remaining` lists old records still present. If any remain, the answer is `200` with `confirmed:true` and `remaining` non-empty; retry with `DELETE /consoles/{n}/devices/{uuid}` / `DELETE /consoles/{n}/devices` (`ocd console unpair`).
  - Final device list unreadable (or only partially readable, with a record missing a readable uuid) after all removals reported ok: `502 pairing_duplicate_cleanup_failed` (same code/status as before, truthful fields), `confirmed:true`, `paired` the new device, `unverified` lists the old devices whose removal could not be verified (`replaced`/`remaining` empty), message says the new device was paired and to check `ocd console devices <n>`; never says an earlier record could not be removed or to unpair/re-pair, and a partially readable list is never treated as clean success or as proof that an old device was replaced. If some removals had already failed, `200` carries `remaining` and `unverified` as known.
  - New device no longer listed after removing old devices: `502 pairing_duplicate_cleanup_failed`, `confirmed:false`, `paired:null`, old devices classified into `replaced`/`remaining`, message says it was confirmed paired but is no longer listed and points to `ocd console devices <n>`.
  - Console stopped during removal: `409 console_not_running`, `confirmed:true`, `paired` the new device, `unverified` for removal requests whose outcome could not be verified and `remaining` for unprocessed/known-present devices; check devices.
  - Operation deadline expired during removal: `504 pairing_timeout`, `confirmed:true`, `paired` the new device, `unverified` names old devices whose removal was requested (one may still be removed shortly after) and `remaining` names unprocessed/known-present ones; check devices.
  - Complete success: `200`, `confirmed:true`, `remaining:[]`, `unverified:[]`, `replaced` lists every old record confirmed removed. `previously_paired` is true when an older same-certificate record was found (this Sunshine refuses a certificate in two records with "Client certificate identity is not enabled"; the daemon reads only whitespace-normalized `cert` fields from `sunshine_state.json` in memory).
- Only one pairing or unpairing operation (`POST /pairing/pin`, `DELETE /devices/{uuid}`, `DELETE /devices`) runs at a time per console. The device-list check, PIN pairing/confirmation and every old-device removal happen under the same per-console lock, so two simultaneous requests cannot both get in. A second one while the first is in progress is refused immediately with `409 pairing_busy` (`console <n> already has a pairing or unpairing in progress`); it is never queued and never waits for the first. `GET /pairing/requests`, `GET /devices` and other consoles are unaffected. The slot belongs to the operation, not to the connection: it stays held if the client disconnects and is released on success, error, timeout, console stop and panic; a console stopped during a pairing answers `console_not_running`.
- Hidden failures map as for `GET /pairing/requests` (`sunshine_unavailable`, `sunshine_auth_failed`, `sunshine_unexpected_response`, `sunshine_bad_response`, `sunshine_certificate_unavailable`, `sunshine_certificate_mismatch`, and `409 console_not_running` if the console stops or is replaced mid-operation) plus `503 sunshine_credentials_unavailable`. A pairing never holds the console operation gate: other routes and consoles keep working, and stopping the console during it is clean and answers `console_not_running` with the facts above.
- The CLI exits `0` only when the HTTP status is 2xx, the answer names the paired device (`paired` object with a non-empty `name` or `uuid`), `confirmed` is true or absent (older daemon), `remaining` is empty and `unverified` is empty; otherwise it exits `1` and prints the same facts (confirmed/paired, replaced, remaining, unverified) and `ocd console devices <n>` when something is unverified, never the PIN. A 2xx answer without a named paired device is never a success: it exits `1` with `the answer didn't say which device was paired; check with: ocd console devices <n>`. On error answers an absent `confirmed` never counts as confirmed: the CLI prints the original error plus only the outcome facts actually present in the answer.

#### `GET /consoles/{n}/devices`

Lists devices paired to console `n`'s Sunshine:

```json
// 200
{"console":1,"devices":[{"name":"phone","uuid":"...","enabled":true}]}
```

Certificates are never returned (Sunshine's list does not expose them either). Same console/Sunshine errors as above; `name`/`address`/`uuid` are bounded printable text.

#### `DELETE /consoles/{n}/devices/{uuid}`

Unpairs one device by `uuid` (`400 invalid_device_id` if it is not 1..64 ASCII letters, digits, `-` or `_`):

```json
// 200
{"console":1,"uuid":"...","removed":true}
// 404 when not paired
{"error":{"code":"device_not_found","message":"console 1 has no paired device '...'"}}
```

#### `DELETE /consoles/{n}/devices`

Unpairs every device of console `n` (what the Sunshine web UI calls Unpair All; profiles, games and saves are untouched):

```json
// 200
{"console":1,"unpaired":true}
```

### `POST /config/reload`

Reloads and validates the config file as a whole. Used for external edits of `config.toml`; CLI config commands use the endpoints below so that the daemon is the only writer while running. Reads the file and applies the snapshot inside the config file lock, serialized with all config writers and test bookkeeping.

```json
// 200
{"reloaded":true,"profiles":3,"consoles":2}
// 400 invalid_config or 409 config_in_use (current config untouched)
```

Before the first successful rebuild, only additions are accepted; removals or changes of existing entries are refused. Additions are also accepted while a console operation is in flight; removals/changes are refused with `409 config_in_use` until it finishes.

### `POST /config/profiles`

Adds a profile directly through the daemon (admin only; used by `ocd profile add` when a daemon is running). `home` is optional (additive). When it is absent, `ocd` creates or safely reuses the private default folder `$XDG_DATA_HOME/open-console-profiles/<id>` (or `$HOME/.local/share/open-console-profiles/<id>` when `XDG_DATA_HOME` is unset; see ADR 0007 and `docs/CONFIG.md`) and registers it. An existing folder at that default path is reused only when it is a real directory owned by the current user and empty; a non-empty one is refused with `400 invalid_config` telling to pass it explicitly as `home` if it is meant, symlink components are never followed, and a failure after creating the folder removes only the empty folders that call created. An explicit `home` behaves exactly as before. The response additively includes the home used in the admin response only: `GET /profiles` still omits `home` on both admin and slot sockets, and slots never receive homes.

```json
// Request
{"id":"c","name":"Profile C","home":"/home/example/profiles/c"}
// Request without home (creates or safely reuses the default folder)
{"id":"d","name":"Profile D"}
// 200
{"profile":{"id":"c","name":"Profile C","home":"/home/example/profiles/c"}}
// 400 invalid_config (validation error), 409 config_in_use (busy)
```

### `POST /config/consoles`

Adds a console at the first free index using the daemon's host port probe (admin only; used by `ocd console add`).

```json
// Request (name may be omitted or null)
{"name":"Extra"}
// 200
{"console":{"index":2,"name":"Extra","port":29089},
 "skipped":[{"index":1,"port":28994,"note":"; host ip_local_port_range ..."}]}
```

The `note` is empty unless the host ephemeral range overlaps the skipped block.

### `DELETE /config/consoles/{n}`

Removes an idle console (admin only; used by `ocd console remove`). Refused with `409 config_in_use` if the console is running, has a session or an operation is in flight.

```json
// 200
{"removed":{"index":2,"name":"Sala","port":29089}}
// 404 console_not_found, 409 config_in_use
```

### `POST /config/games`

Adds a hand-added local game through the daemon as `ready` at once (admin only; used by `ocd game add` when a daemon is running). Same strict validation as the CLI (id, name, absolute folder without `..`, executable relative inside the folder with `/` separators and a regular file, optional arguments, optional `no_conhost`, optional Proton tool or PC default; refusals for `/etc`, system and runtime directories, nested folders inside another game, Proton tool names containing `:`/`,`, and reusing a game id that already has profile data/saves; path overlap rules, except that a folder strictly inside the configured Steam library's `steamapps/common/` is allowed when it belongs to no installed Steam app (no appmanifest `installdir` overlaps it) and is not a tool folder; if any appmanifest in the library cannot be read or parsed (truncated/unreadable), folders inside `common/` are refused with a clear reason (fail closed) while folders outside the library are unaffected; such a folder is mounted read-only like any other local game; arguments whose resulting launch metadata would exceed the 64 KiB metadata limit are refused with a clear reason at add/confirm time instead of creating a permanently unlaunchable game). Refused with `409 config_in_use` while a console operation is in flight only for removals/changes; additions are accepted. Refused with `409 config_in_use` on reload/removal while a running console has the game's folder mounted. On success a `games_changed` event is published.

```json
// Request
{"id":"graveyard-keeper","name":"Graveyard Keeper",
 "dir":"/home/example/Juegos/Graveyard Keeper v1.4",
 "exe":"Graveyard Keeper.exe","args":["--windowed"],
 "proton":"GE-Proton11-14"}
// 200
{"game":{"id":"graveyard-keeper","name":"Graveyard Keeper","state":"ready"}}
```

### `POST /config/games/confirm`

Admin only (used by `ocd game confirm`). Confirms a detected local game or edits/updates a configured game with the same strict validation as `POST /config/games`. Without `edit`, it confirms a detected game or updates an existing `pending` game's data in place (clearing any failed-test reason and test marker), stores the entry as `pending` until the separate test-result step approves it, and keeps all previous behavior: confirming over an existing `ready` game is refused with `400 invalid_config` (`game '<id>' already exists`). Request body is the same as `POST /config/games` plus optional additive `"from":"<detected-id>"` and `"edit":true`; `from` is only valid here and `edit` is only valid here (on `POST /config/games` both are rejected with 400 `bad_request`). When confirming a detected entry by its own detected id or by `from` and `args` is absent (CLI: no `--arg`), the detected shortcut's parsed `args` are stored; an explicit empty list (`"args":[]`, CLI `--no-args`) stores no arguments. When the detected shortcut's launch options could not be parsed and no arguments were given, confirm still works with no arguments and additively returns `"warning"` saying the launch options were not carried (CLI prints `warning: ...`). Without `edit`, editing an already confirmed game without `args` keeps the previous behaviour: it is treated as an empty list and clears its stored arguments (there is no field-absent merge). `"args"` is optional on `POST /config/games` too; absent means no arguments as before. With `"edit":true` (CLI `ocd game confirm <id> --edit`): `id` must be a configured local game in any state (`ready`, `pending` or `unavailable`), else `404 game_not_found`; the request replaces its data and makes it `pending`, clearing any failed-test reason, persisted test marker and in-memory test attempt. In an edit, absent `args`/`no_conhost`/`proton` keep the current values; explicit values replace them (including `"args":[]` and `"no_conhost":false`); `name`, `dir` and `exe` are still required. `from` and the shortcut-link rules are the same as without `edit`: an existing link is kept across the edit, an explicit `from` may switch it, and unknown/already-linked `from` is refused. An edit compares what the console would run: `name`, resolved `dir` and `exe`, `args`, `no_conhost` and effective `proton` (a stored absent `proton` equals the resolved PC default); the shortcut link is not part of the definition. An edit of a `ready` game that changes nothing keeps it `ready`, writes nothing, returns `"unchanged":true` and the CLI prints `game '<id>' is unchanged`. Editing never adds a shortcut link by itself (the detected-id and exact-identity conveniences are only for first confirmations): it keeps an existing link (also one read from a raw invalid entry) and otherwise only `from` links it. If only the link changes through `from`, the link is updated and the state is kept (a ready game stays ready, a pending game stays pending with its bookkeeping; anything that changes the definition makes the game `pending` and returns `"game":{"state":"pending",...}` with `"unchanged":false`). A stored absent `proton` stays absent when not given. `"proton":""` explicitly means the PC default in add, first confirm and edit: it is stored as an absent/default proton (GET /games then shows the resolved effective default with `proton_default:true`), overrides the current proton in an edit and the detected shortcut's proton in a first confirmation; absent or `null` keeps today's meaning (edit keeps the current, a detected confirmation stores the shortcut's own resolving Proton or nothing when it has none/unresolved, otherwise the default). An explicit non-empty `"proton"` is always stored as given (pinned, `proton_default:false`); if it names the same effective proton as the stored value in an edit, the game stays `ready` but the edit is not `"unchanged"` because the config changed. Console metadata always receives the resolved effective Proton and the definition fingerprint covers that effective value, so a PC default change makes an earlier console refuse with the existing restart message; if no Proton can be resolved the game is `unavailable` with the reason, never ready. A raw invalid entry's unreadable `args` are never silently dropped by an edit without `args`: the edit is refused asking for explicit `args`/`[]` (CLI `--arg`/`--no-args`). A raw invalid entry's readable `dir`/link/args/`no_conhost`/`proton` are respected; if its folder cannot be read and the id already has files in its profile game overlay `lib-upper/local/<id>/game`, a `dir` edit is refused like any other changing over old overlay files. An edit is refused with `409 game_running` while that game is open, `409 test_in_progress` while a test launch attempt for it exists, and `409 config_in_use` while a console operation is in flight, leaving `config.toml` byte-identical. Editing a mounted game while a console runs but the game is not open/tested is allowed; that console keeps its old mount and refuses a normal or test launch with the existing definition-mismatch check and message saying to restart the console, while slots stop listing the game while it is pending. Editing never touches profile saves, prefixes or per-game layers of that id; if `dir` changes while any profile's `lib-upper/local/<id>/game` overlay holds files from the old folder it is refused with `400 invalid_config` explaining that the overlay would mix two folders (move the folder back or use a new id); a prefix-only layer does not block the folder change and stays attached to the id. A confirmed game is linked to a detected shortcut only by one of: the confirmed id is the detected entry's id; `from` names the detected entry; the game already had a link (kept across any edit of name, exe, folder or args until removal or `from` names another); or one exact identity match on resolved exe, folder and parsed launch options equal to `args`. There is no fallback by name, folder, relative exe or unique-in-folder. Unknown `from` or a `from` already linked to another game (including by its own detected id) is refused with a clear reason naming the owning game and leaves the config unchanged. When `proton` is omitted and a shortcut is linked, the shortcut's own Proton is stored if it resolves to an installed tool, and nothing is stored (PC default, `proton_default:true`) if the shortcut has none or names an unresolved tool. The link is an identity hash (never an account id), so confirming with the user's own id after `--from`, or editing a linked game, never lists both the confirmed game and the shortcut it came from. With no link nothing is hidden: both are listed, and the response additively includes `"linked_shortcut": <detected id or null>`, and when detected shortcuts share the folder `"hint"` (human message with detected id(s) and complete confirm command(s) using `--name`, `--dir`, `--exe` and `--from`) plus `"link_hint":{"shortcuts":[{"id","name"}],"message":...}`. Without `edit`, confirming/editing drops any test attempt for the game when the definition changes, including offline edits; an identical confirm keeps an in-memory `starting` attempt (the persisted `launched` marker is cleared by confirm as before, so a launched attempt is dropped). Confirming over an existing `ready` game is refused with `400 invalid_config` (message `game '<id>' already exists`) and leaves the file byte-identical; the same mounting/config-in-use rules apply, except the edit case above. On success a `games_changed` event is published (not for an unchanged edit). `POST /config/games` also rejects `"edit":true` with `400 bad_request`.

```json
// 200
{"game":{"id":"graveyard-keeper","name":"Graveyard Keeper","state":"pending"}}
// 200 for an unchanged edit of a ready game
{"game":{"id":"graveyard-keeper","name":"Graveyard Keeper","state":"ready"},"unchanged":true,"linked_shortcut":null}
```

### `DELETE /config/games/{id}`

Removes a local game from the config (admin only; used by `ocd game remove`). Also removes a raw hand-edited `[[games]]` entry that failed to parse/static validation, so a mistake can always be cleaned up without locking out `ocd` (`ocd game list` shows it as `unavailable` with its reason; entries without a usable id get the listed positional handle `invalid-<n>`, which this route accepts). Duplicate ids are all listed `unavailable` with a duplicate reason and never mounted. Never deletes game files, profile prefixes or saves. Refused with `409 config_in_use` while a running console has that game folder mounted; `404 game_not_found` when absent.

```json
// 200
{"removed":{"id":"graveyard-keeper"}}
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

Picking a profile never starts a source in the background: a source's client (Steam) opens only when a game is launched and closes completely when that game ends. The removed `[prepare]` section and per-profile `prepare` key are accepted and ignored in old config files (see `docs/CONFIG.md`).

### `DELETE /session/profile`

`200 {"profile":null,"state":"idle"}`.

### `GET /session`

`200 {"session":<session>}`.

### `GET /games`

`200 {"games":[<game>, ...]}` containing only ready games (`state:"ready"`); safe messages on errors. Uses the same shared, cached single-flight scan and cached serialized ready-only body as the admin `/games` endpoint, so a flood of slot list requests never re-filters or re-serializes hundreds of games.

### `GET /games/{source}/{id}` and `GET /games/{source}/{id}/images/{kind}`

Same source-neutral detail and image endpoints as the admin API, limited to games in the current library listing. Ids are validated before any disk access and messages are slot-safe (no host paths). Images resolve user first, then the source provider.

### `POST /session/launch`

Request: `{"source":"steam","id":"332310"}` or `{"source":"local","id":"graveyard-keeper"}`.

`200 {"launched":{"source":"steam","id":"332310"}}`.

Same rules as the admin launch: the session gains `game` in state `opening`; a different game while one is `opening`, `running` or `closing`, or any launch while a running game is `closing`, returns `409 game_running` naming it; the same game while `opening` or `running` keeps today's behaviour, and after a cancelled opening it is a new opening.

### `POST /session/close-game`

Ends only the game (see the admin endpoint for outcomes). Slot response omits `console`:

```json
{"source":"steam","id":"332310","outcome":"closed","message":"the game was closed"}
```

`409 no_game` with no tracked game (including just after it ended); `closed` and `cancel_requested` are the only outcomes.

### `POST /session/game-state`

Internal report endpoint written by the console image's long-lived game watcher (not by the launcher page). Reports come from the environment where games run and are treated as untrusted: the body is bounded by the normal request limit, source/id/state/reason/message are validated and length-bounded (`message` at most 512 bytes, sanitized to printable bounded text for `failed`; unknown fields are rejected), and a report whose source/id does not match the game currently tracked for this console returns `409 game_mismatch` without changing anything. A report can only affect this console's own game state.

Request fields: `source`, `id`, `state` (`opening` | `running` | `closing` | `ended`), optional `attention` (boolean; omitted means false, only for non-ended reports), `reason` (`exited` | `failed`, required for `ended`; `message` only with `failed`), and the optional additive `stage` (`starting_client`, `updating_client`, `signing_in`, `syncing`, `installing`, `preparing_graphics`, `launching`, `closing_game`, `closing_client`) and `progress` (integer `0..=100`, only with a stage). An unknown or wrong-typed stage drops the stage (and its progress); bad or out-of-range progress drops only the progress; the report still counts and returns `200`. Ended reports ignore `stage`/`progress`.

```json
{"state":"opening","source":"steam","id":"332310","attention":true,
 "stage":"starting_client","progress":0}
{"state":"opening","source":"steam","id":"332310","stage":"updating_client","progress":20}
{"state":"running","source":"steam","id":"332310"}
{"state":"closing","source":"steam","id":"332310","stage":"closing_game"}
{"state":"closing","source":"steam","id":"332310","stage":"closing_client"}
{"state":"ended","source":"steam","id":"332310","reason":"exited"}
{"state":"ended","source":"steam","id":"332310","reason":"failed",
 "message":"the game could not be opened"}
```

- The source's client lives only while its game lives. A game that ends by itself: the image reports `closing` + `stage:"closing_client"` (no player request) and then `ended` once the client is gone; `ocd` ends it with reason `exited`. A close asked by the player, profile release/pick/switch, console stop or a cancelled opening: the image reports `closing` + `stage:"closing_game"`, then `closing` + `stage:"closing_client"`, then `ended` only when the client is gone; `ocd` ends it with reason `closed`. A failed opening reports `ended` + `reason:"failed"` with a safe message (also when the client is closed after it) and keeps reason `failed`. Reports from the image are source-neutral and path-free (`the game could not be opened` for a Steam launch-log failure); `ocd` sanitizes and bounds the message before publishing it.
- A repeated report with the same state and a new `stage`/`progress` updates the game and publishes one `game` event; an identical report publishes nothing. A state change without a stage clears the previous stage and progress. A non-ended report may update `attention` even when the state itself is unchanged. Response: `200 {"ok":true,"changed":<bool>}`.

Helper status (`oc-profile status --json`) uses the same `game` field names after a daemon restart, and absence of the additive fields is tolerated:

```json
{"profile":"a","running":true,"session_ready":true,"busy":false,"game_state_known":true,
 "game":{"source":"steam","id":"332310","state":"closing",
         "stage":"closing_client","progress":40,"attention":false}}
```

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
- State events are published when a reservation is taken (starting/stopping) and when it ends, whatever the outcome; a client that subscribes mid-pick gets the correction if it fails.
- A library warning describes a changed app or an unreadable library while a console has it mounted; slot sockets receive warnings only for their own console and never a host path.
- Game state changes are additive events sent to the admin socket and to the owning slot socket (a `failed` last attempt can come from Steam's launch log as described under session `game`; `message` is always source-neutral and path-free):

```json
{"type":"game","seq":16,"console":1,"source":"steam","id":"332310","state":"opening",
 "stage":"launching","progress":45,"attention":true}
{"type":"game","seq":17,"console":1,"source":"steam","id":"332310","state":"running"}
{"type":"game","seq":18,"console":1,"source":"steam","id":"332310","state":"closing",
 "stage":"closing_client"}
{"type":"game_ended","seq":19,"console":1,"source":"steam","id":"332310","reason":"closed"}
{"type":"game_ended","seq":20,"console":1,"source":"steam","id":"332310","reason":"exited"}
{"type":"game_ended","seq":21,"console":1,"source":"steam","id":"332310","reason":"failed",
 "message":"the source ended before the game started"}
```

  `type: "game"` is emitted whenever the game starts, its state/stage/progress changes or its `attention` changes (`opening`, `running`, `closing`; optional `name` when known; optional `stage` and `progress` when known; optional `attention: true` only while true). `type: "game_ended"` is emitted once when it ends with `reason`: `exited` (the game ended/crashed by itself and the client closed; no player request), `closed` (asked by the player through `close-game`, profile release/pick/switch or console stop, including a request while the client was already closing) or `failed` (the source ended, refused or logged `LaunchApp failed` before the game ever ran, also when the client is closed after it; Steam's `Install=1` helper is not the game or its end), with a short source-neutral safe `message` only for `failed` (for example `the game could not be opened`, never a host path or source error text). The session snapshot carries the same `game` object; after the end `game` is absent. State events also carry the new snapshot with `stage`/`progress`.

- A `game_details` event is additive and sent to all connected clients when new details are stored for a game:

```json
{"type":"game_details","seq":20,"source":"steam","id":"332310"}
```

- A `games_changed` event is additive and sent to all connected clients (admin and slots) when a local game is added, confirmed, removed or its test result changes its ready/pending state, so clients refetch `/games`:

```json
{"type":"games_changed","seq":21,"source":"local","id":"graveyard-keeper"}
```

- `seq` is monotonic per daemon. A client that cannot keep up has its bounded queue filled and is dropped; other clients and requests are unaffected.
