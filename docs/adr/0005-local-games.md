# ADR 0005: Hand-added local games as a second source beside Steam

Date: 2026-12-26 · Status: accepted · Specs: S5, S7, S8, S11, S13 · Log: L66, L98 · Task: T9

## Context

The launcher must not be Steam-only (S13, L66): games installed outside Steam,
added by hand from a plain folder on the PC, appear in the launcher with the
Steam library and open without a Steam client, account or Steam in the profile.
The first case is Graveyard Keeper (a 32/64-bit Windows Unity game in a folder
with a space and a version in its name), currently a non-Steam shortcut run by
GE-Proton11-14, whose tool manifest requires `SteamLinuxRuntime_4` from the PC
library. Saves remain per profile (S11) and the PC library is never modified
(S8).

## Decision

1. **A new source `local` beside `steam`.** It uses the existing provider
   interface (`GameProvider`, `GameSummary`, user image path, optional details)
   and the source-adapter interface (`/usr/local/lib/oc-profile/sources/<source>`)
   used by the image launcher. `source` + `id` identify a game; `local` ids
   follow the profile-id rule `[a-z0-9][a-z0-9_-]{0,31}`. Nothing in the local
   path depends on Steam running, on a Steam account or on Steam installed in
   the profile.
2. **Config and CLI.** The hand-added game lives in `config.toml`
   (`[[games]]`: `id`, `name`, `dir`, `exe`, optional `args`, optional `proton`,
   and a named `runner` kind, `"proton"` today). `ocd game add`,
   `ocd game list` and `ocd game remove` follow the profile/console command
   style: messages and exit codes as the other CLI commands, the daemon is the
   only writer while running, and removal or change is refused while a console
   has the folder mounted. Removal never deletes game files or profile saves.
   Validation is strict like profiles: canonical absolute folder, no `..`, no
   overlap with HOME itself (folders inside HOME are allowed), profile homes,
   data/config directories or the Steam library; executable relative inside the
   folder and a regular file; optional arguments and Proton tool name bounded;
   tool must exist in library `common/` or compatibilitytools.d, with a
   deterministic PC default when omitted.
3. **Mounts and per-profile layers.** At console start `ocd` mounts every
   configured and present game folder read-only at `/run/oc-games/<id>` and
   writes its launch metadata read-only at `/run/oc-games-meta`; the PC's
   `compatibilitytools.d` is mounted read-only at `/run/oc-compat-tools`. The
   session and every profile detach those views fail-closed. Each profile's
   setup mounts the game folder with a per-profile/per-game writable overlay at
   `/games/<id>` (`upper=lib-upper/local/<id>/game`, `work=lib-work/local/<id>/game`),
   binds its own prefix at `/local-games/<id>/compatdata`
   (`lib-upper/local/<id>/compatdata`), and gives each compatibilitytools.d
   Proton tool a per-profile writable overlay under
   `lib-upper|lib-work/compat-tools/<tool>`. The PC's prefix is never used and
   profiles never see each other's layers (S11). Because mounts are fixed at
   console start, a game added later is reported with a clear "restart the
   console" refusal at launch.
4. **Runner `proton`.** The source adapter reads the launch metadata, locates
   the configured Proton tool and its required Steam Linux Runtime from the
   tool manifest and library appmanifest, exports the variables Proton needs
   (`STEAM_COMPAT_DATA_PATH`, client install path, library/install/tool paths
   and mounts, pressure-vessel variable dir), and runs
   `runtime/_v2-entry-point --verb=run -- proton run <game exe> <args>` outside
   Steam with `launch.sh`'s uid 1000/no_new_privs/empty-caps privileges and the
   same profile namespaces. Wine's console host is disabled (as for Proton's
   Steam wrapper, GUI games do not need it) so trivial console programs such as
   `cmd.exe /c exit 0` run and exit instead of hanging. The runner is a named
   kind so an emulator or native Linux runner can be added later without
   changing the game identity or config shape; both are out of scope today.
5. **State and closing are source-neutral.** The watcher's `p` rule identifies
   the launched game's Windows processes in the profile's new sessions after the
   launch baseline (not Steam's prepared session, helpers, or unrelated profile
   processes), survives wrappers exiting or re-parenting, ignores Wine service
   helpers (`winedevice.exe`, `services.exe`, `wineserver`, `conhost.exe`, ...)
   for the running state, and ends when the game's own processes are gone. A
   failure before the game runs reports the existing `failed` outcome with the
   source-neutral message `the game could not be opened`. Closing asks once,
   waits, then forces as L79. A user cover uses the existing
   `<data dir>/games/local/<id>/cover.*` resolution; a name alone is a complete
   tile (S13).
6. **Saves import.** `ocd profile import-saves` for `local` takes an explicit
   `--from <prefix dir>` and copies the PC's prefix into the same per-profile
   location at `/local-games/<id>/compatdata` through the shared copy engine,
   with the Steam guarantees (profile reservation, replace/backup, skipped
   special files, PC read-only and PC-prefix-in-use check, marker/legacy rules).
   `profile saves` lists configured local games with `pc_has_data = false`.

## Consequences

- Positive: non-Steam games are first-class in the launcher and API without
  reopening the Steam lock-in; per-profile isolation and read-only PC inputs
  follow the existing patterns; the provider and runner seams are explicit.
- Negative / limits: a new game needs a console restart to mount; emulator and
  native Linux runners are not implemented; the local runner relies on Proton's
  `run` verb and the tool manifest's `require_tool_appid` being present; game
  recognition matches Windows process paths and known Wine helper names, and a
  renamed or unusual helper could cause a false "running" or "ended" until
  closed/forced; local game saves live in the Proton prefix and game-folder
  overlay, not in a launcher-specific format.
