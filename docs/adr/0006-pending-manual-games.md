# ADR 0006: Pending manual games, on-request detection and explicit test approval

Date: 2026-12-28 · Status: accepted · Specs: S9 · Task: T6

## Context

The owner asked that non-Steam installations already present on the PC appear
as pending in the desktop app and become usable from consoles only after the
person confirms their data and tests them once (S9, `plan.md`). Consoles must
only list and open ready games; the existing local-game state was explicit and
additive (`ready`/`unavailable`, ADR 0005) so `pending` can now be added
without breaking old configs or slots.

## Decision

1. **State stays in `[[games]]`, additive and backward compatible.** A
   `[[games]]` entry gains three optional fields: `state` (`"pending"` only;
   omitted means `"ready"`), `reason` (why a pending game is still pending,
   from its last failed test) and `test_launched` (a test launch was accepted
   and its explicit result has not been reported yet). Old config files load
   and serialize as before; a hand-edited unknown state stays an unavailable
   raw entry without locking out `ocd`. `unavailable` is never stored: it is
   computed from the existing strict validation and live filesystem checks, so
   a pending game whose folder or Proton disappears is shown `unavailable` with
   its reason.
2. **Detection is read-only and on request, never a background scan.** The
   first detector reads the desktop Steam's `userdata/*/config/shortcuts.vdf`
   (bounded binary KeyValues parser in `oc-steam`) and the chosen compatibility
   tool from `config/config.vdf` `CompatToolMapping`. Account directory names
   are never read into results, logs, ids, errors or config, so no SteamID or
   account name is printed or stored. Only shortcuts with a mappable absolute
   Windows `.exe` path are considered; ones that fail strict `game add`
   validation are shown `unavailable` with a reason, and non-Windows shortcuts
   or unmappable paths are left out. Malformed or oversized files are skipped
   without breaking the listing. Steam files are never written. A shortcut
   whose executable matches a configured game is not listed twice. Detection
   runs when games are listed on the admin side and on the explicit rescan
   route/command; the Steam shortcut files are watched by the listing cache.
   Detected candidates have deterministic slug+hash ids and no persisted state
   until confirmed.
3. **Confirmation stores pending, test approval makes ready.** Confirming
   (including editing) a detected or pending game goes through the same strict
   validation as `game add` and stores it as `pending`, using the same
   `POST /config/games/confirm` / `ocd game confirm` operation. `ocd game add`
   keeps its old behavior: a hand-added game is `ready` immediately. The admin
   test launch (`POST /consoles/{n}/games/{id}/test`, `ocd game test`) opens a
   pending game through the existing local launch path on a running console,
   picking or switching to the profile the caller named. Pending games are
   mounted at console start like ready games so this path exists, but slots
   still list and launch only ready games; normal launch of a pending or
   unavailable game is refused with `game_not_ready`. The daemon never decides
   success from process lifetime: a separate explicit result step
   (`POST /games/local/{id}/test-result`, `ocd game test-ok`/`test-fail`)
   reports whether it worked. Worked requires a prior test launch and a valid
   game, then clears pending fields; failed keeps it pending with the reason
   and requires a new test before approval. A test is a daemon-owned attempt
   with phases `starting` (in memory only, recorded before the pick) and
   `launched` (set only after the launch succeeds and only if the same attempt
   is still current and not failed; only this phase is persisted, with its
   definition fingerprint). The whole precheck+pick+launch+record sequence runs
   in a daemon-owned task, so a client disconnecting never skips recording or
   cleanup; attempt identity prevents an older completion from promoting or
   removing a newer attempt. Any failure at any moment removes the attempt.
   A daemon restart drops every in-memory `starting` attempt; a persisted
   `launched` marker is kept only while the launched game is still observed,
   and cleared when the game is gone (session idle) because the outcome is
   unknown and a new test is required. State-only changes (pending↔ready,
   reason, test marker) do not remount a running console; changing the folder,
   executable, arguments or Proton of a mounted game still requires stopping
   the console, except the explicit edit path in point 8 (which leaves the old
   mount with its old fingerprint so launches there refuse until a restart).
4. **Slots and events.** Slot `/games`, slot details and slot launches only
   accept `ready` games; non-ready local games are refused with a clear
   `game_not_ready` error and never expose host paths on slot sockets. Admin
   game listings include ready, pending and unavailable entries plus detected
   candidates, with local `dir`/`exe`/`proton` and `detected: true` only on
   admin answers. A `games_changed` event is published to connected clients
   whenever the admin adds, confirms, removes or records a test result.

5. **Follow-up after independent verification.** Stored shortcut appids are
   converted from Steam's signed int32 to unsigned keys so the chosen
   `CompatToolMapping` entry matches; internal tool names resolve through each
   tool's `compatibilitytool.vdf`/`toolmanifest.vdf` and Steam's own names map
   only to installed tools: `proton_hotfix` resolves only to an installed
   `Proton Hotfix`, never silently to another Proton, and unhandled aliases
   such as `proton_next`/`proton_beta` are not guessed; unresolved names fall
   back to the PC default Proton with a clear reason instead of guessing a
   nonexistent or different tool; `LaunchOptions` are named in the reason and
   never run; one non-UTF-8 shortcut name is skipped without hiding the
   account's other shortcuts; Unicode direction overrides are stripped. Confirm
   without `--proton` keeps the detected shortcut's Proton, and a confirmed
   game remembers only the shortcut identity (never an account id): the
   resolved executable plus folder plus the exact launch options string
   trimmed only at the ends, hashed. Display names are not part of identity, so
   copies in several Steam accounts (or renamed copies) count once, while
   shortcuts differing only in launch options (for example emulator ROMs on one
   executable, or quoted spaces that differ) are distinct candidates with
   distinct stable candidate ids. Listing/dedup, candidate ids, stored links
   and hide-after-confirm all use this one identity. Guessing which shortcut a
   confirmed game came from was removed after repeated wrong hidden games: a
   game links only when the confirmed id is the detected id, explicit `--from`
   names it, it already had a link (kept across any edits until removal or
   another `from`), or one exact identity match compares resolved exe, folder
   and parsed launch options to the args. Unknown or already-linked `from` is
   refused (naming the owning game when it is already linked by its own detected
   id too); there is no fallback by name, folder, relative exe or unique folder
   candidate. Without a link both entries stay listed and confirm returns a
   same-folder hint with complete `--from` confirm commands. Launch options are
   carried complete and exact in `launch_options` (no truncation or text
   rewrite, bounded at 16 KiB with a clear refusal reason) and parsed as
   Windows-style plain arguments into `args` when representable (plain
   `key=value` arguments after the first token such as `+set k=v`, `-ResX=1920`
   or `ResX=1920` are ordinary arguments; only leading `NAME=value` before
   `%command%` are environment assignments). Confirming a detected entry by its
   own detected id or `--from` without `args`/`--arg` stores the parsed `args`;
   an explicit empty list/`--no-args` stores none; when the options could not be
   parsed and none were given, confirm still works without arguments and says
   the launch options were not carried. Editing an already confirmed game
   without `args` keeps the previous behaviour and clears its arguments. CLI
   `game list`/`game rescan` keep their tab-separated row and print the complete
   options and shell-quoted ready-made `--arg` values on additional indented
   lines after it. Options containing `%command%`, unbalanced quotes or
   unrepresentable sizes omit `args` and say in the reason they will not be
   carried and to fill them in by hand, never silently dropping them.
6. **Test launch and approval are strict.** A test launch checks everything
   (console running, game pending/available/mounted with its current
   definition, no open game, profile mounted and free or already active on that
   console) before changing anything: another active profile or any open game
   is refused with 409 and the running game/profile stay; concurrent test
   launches for the same game are refused with `test_in_progress`. A test is an
   explicit attempt with two phases: `starting` (recorded in memory before the
   pick) and `launched` (set only after launch succeeds, only if that same
   attempt identity is still current and not failed; persisted with the
   definition fingerprint). The whole pick+launch+record sequence runs in a
   daemon-owned task independent of the client connection; any failure at any
   moment (pick, launch error/timeout, failed/ended report before or after
   launch returns, cancellation) removes the attempt, and an older attempt's
   completion can never promote or remove a newer one. Only `launched` with the
   same definition can be approved; `starting` never can. Marker and reason writes are bookkeeping serialized with real config writes
   by the config file lock, never gated or delayed by console operations; every
   config read that becomes the daemon snapshot (start, reload, config tasks,
   bookkeeping) happens under the same file lock as its apply. One lock order:
   daemon `reload_lock` and the attempt lock may be held outside the config
   file lock; they are never acquired while holding the file lock. A reload
   therefore never leaves memory different from the file. If the write itself
   fails (disk error) the attempt is not approvable and the answer says the
   game opened but the test could not be recorded; a console stop during the
   launch cancels the attempt with a truthful error, and a failed stop says the
   stop failed instead of claiming the console is stopping. A daemon restart
   drops in-memory `starting` attempts; a persisted `launched` marker is
   reconciled: game gone (session idle) clears it and requires a new test, game
   still observed keeps it, and a normal close before approval stays
   approvable. `ocd game test-ok` requires the running daemon: with it stopped
   it refuses with exit 1 telling to start it (`systemctl --user start ocd.service`)
   and run the test again if needed; offline confirm/edit still work and drop
   any attempt when the definition changes, while an identical confirm keeps an
   in-memory `starting` attempt (confirm clears a persisted `launched` marker).
   Console launch metadata
   carries the same definition fingerprint, so confirming with the daemon
   stopped while a console runs cannot test the old definition: the console
   must be restarted. Metadata written by the previous daemon without a
   `definition` field is still accepted for normal ready-game launches as
   before; test launches require the field, and unreadable, symlinked,
   non-regular or over-limit metadata refuses the launch with a clear reason
   instead of skipping the check.
7. **Unowned folders inside Steam's `common/`.** A local game folder strictly
   inside the configured `steamapps/common/` is allowed only when no
   appmanifest `installdir` overlaps it and it is not a Steam tool folder; if
   any appmanifest in the library is truncated, unreadable or malformed the
   check fails closed and refuses folders inside `common/` with a clear reason
   (folders outside the library are unaffected). Such a folder is mounted
   read-only exactly like any other local game (writes still go to the
   profile's own layer). The library itself, `common` itself, tool folders
   and folders of installed Steam games remain refused. This refines ADR 0005
   after the owner's real shortcuts showed two Windows games installed there;
   Steam files are never modified.

8. **Editing configured games (S9 follow-up).** Admin `GET /games` and rescan answers carry `args` (possibly empty) and `no_conhost` for every configured local game besides `dir`/`exe`/`proton`; these fields never appear on slot answers and `game list` keeps its columns. `POST /config/games/confirm` accepts additive `"edit":true` (CLI `game confirm <id> --edit`): the id must be a configured local game in any state (`ready`, `pending`, `unavailable`, including a raw invalid entry), else `404 game_not_found`. The edit replaces its data and, when the definition changes, makes it `pending`, clearing any failed reason, test marker and in-memory test attempt; absent `args`/`no_conhost`/`proton` keep the current values while explicit values (including empty list and false, CLI `--conhost` for false) replace them; a stored absent `proton` stays absent when not given; explicit `"proton":""`/`--proton ""` selects the PC default, stores it absent, and overrides both an edit's current proton and a first confirmation's shortcut proton (absent/`null` keeps the old defaults), and admin listings/`game list` report the effective default for a game without a stored proton plus additive `proton_default` (`true` absent, `false` pinned); console metadata always receives the resolved effective Proton and the definition fingerprint covers it, so a changed PC default makes an earlier console refuse with the restart message and a game with no resolvable Proton is `unavailable` with the reason, never ready. Explicit `--proton <name>` is always stored pinned, even when it equals the effective default: only the stored representation changes, the game stays (or returns to) its state with `ready` kept, but the edit is not `unchanged` and says so; `name`, `dir` and `exe` stay required and the same strict validation applies. Unchanged compares what the console would run (`name`, resolved dir/exe, `args`, `no_conhost`, effective `proton`; link excluded). Editing never adds a shortcut link by itself (detected-id and exact-identity conveniences are first-confirmation only): an existing link is kept (including one read from raw invalid entry data) and only `from` links/switches it, with unknown/already-linked refused. If only the link changes through `from`, the link updates and the state is kept (pending preserves its bookkeeping); an edit of a `ready` game that changes nothing keeps it `ready`, writes nothing and answers `unchanged:true` (CLI `game '<id>' is unchanged`); any other definition change is `pending`. Edits are refused with the existing codes while the game is open (`409 game_running`), a test attempt exists (`409 test_in_progress`) or a console operation is in flight (`409 config_in_use`), leaving `config.toml` byte-identical. Editing a mounted game while a console runs but the game is not open/tested is allowed: slots hide it while pending and the old console's mount keeps its old definition fingerprint, so normal or test launches there are refused by the existing definition check with the restart-the-console message. Editing never touches profile saves, Proton prefixes or per-game layers of that id. Because the profile game overlay upper `lib-upper/local/<id>/game` lies over the configured PC folder, changing `dir` while that overlay holds files from the old folder would mix two folders and is refused (`400 invalid_config`) with that explanation; a prefix-only layer does not block a folder change and stays attached to the id. A raw invalid entry's readable `dir`, link, `args`, `no_conhost` and `proton` are respected; if its folder cannot be read and the id has files in that overlay, a `dir` edit is refused. One shell-quoting function shared by `game_detect`, the link hint and doctor makes printed `--arg`/path commands exact in both bash and fish (backslashes are escaped outside single quotes); terminal display escapes control characters and does not offer `--arg` for arguments that contain them. Link hints are pasteable commands that reproduce the game: `--proton ''` for the default, `--proton <name>` when pinned, `--no-args` when it has none (otherwise `--arg` values), `--no-conhost` when set, and `--edit --from` on edits so omitted values keep what is stored. A raw invalid entry whose `args` cannot be read refuses an edit without explicit args instead of dropping them silently.

## Consequences

- Positive: manual games can be discovered without writing Steam config or
  running a scanner; old configs and `game add` unchanged; consoles stay
  protected by an explicit ready boundary; every transition and refusal is
  testable through the public CLI/admin API.
- Positive (edit follow-up): the desktop app can edit a ready, pending or
  unavailable manual game without losing its arguments/Proton/workaround or
  its saves; unchanged edits are explicit and harmless, and the old console
  mount is caught by the existing definition check instead of running the old
  binary under the new definition.
- Negative / limits (edit follow-up): changing `dir` of a game that already
  wrote game-folder files in any profile needs a new id or moving the folder
  back; editing does not migrate old prefixes or overlays to another folder.
- Negative / limits: detection currently supports only Steam non-Steam
  shortcuts and maps Proton from `CompatToolMapping` using stored appids, known
  non-Steam appid forms, internal tool names from the tools' own manifests and
  Steam's own aliases (falling back to the configured default with a reason);
  launch options are parsed into `args` for plain options and named with a hand-fill reason otherwise; pending and ready games are mounted at
  console start, so a game confirmed after a console started needs a console
  restart before its test launch; removing a mounted pending game also requires
  stopping the console; a malformed shortcut file is skipped silently.
