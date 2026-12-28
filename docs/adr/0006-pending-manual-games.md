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
   and requires a new test before approval. The test-launch marker is persisted
   in the config so a daemon restart in the middle of a test keeps the pending
   state and allows the result step. State-only changes (pending↔ready,
   reason, test marker) do not remount a running console; changing the folder,
   executable, arguments or Proton of a mounted game still requires stopping
   the console.
4. **Slots and events.** Slot `/games`, slot details and slot launches only
   accept `ready` games; non-ready local games are refused with a clear
   `game_not_ready` error and never expose host paths on slot sockets. Admin
   game listings include ready, pending and unavailable entries plus detected
   candidates, with local `dir`/`exe`/`proton` and `detected: true` only on
   admin answers. A `games_changed` event is published to connected clients
   whenever the admin adds, confirms, removes or records a test result.

## Consequences

- Positive: manual games can be discovered without writing Steam config or
  running a scanner; old configs and `game add` unchanged; consoles stay
  protected by an explicit ready boundary; every transition and refusal is
  testable through the public CLI/admin API.
- Negative / limits: detection currently supports only Steam non-Steam
  shortcuts and maps Proton from `CompatToolMapping` using known non-Steam
  appid forms and aliases (falling back to the configured default); launch
  options are not imported as arguments; pending and ready games are mounted at
  console start, so a game confirmed after a console started needs a console
  restart before its test launch; removing a mounted pending game also requires
  stopping the console; a malformed shortcut file is skipped silently.
