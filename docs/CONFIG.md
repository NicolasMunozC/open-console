# `ocd` configuration

`ocd` stores its configuration in TOML:

- `$XDG_CONFIG_HOME/open-console/config.toml` when `XDG_CONFIG_HOME` is set and absolute. A relative `XDG_CONFIG_HOME` is ignored per the XDG spec and falls back to `HOME`.
- Otherwise `$HOME/.config/open-console/config.toml`.

A missing file means an empty configuration. Read-only commands (`profile list`, `console list`, `help`, `--version`) never create the directory or the file.

## Format

```toml
[[profiles]]
id = "a"
name = "Profile A"
home = "/home/example/profiles/a"

[[profiles]]
id = "b"
name = "Profile B"
home = "/home/example/profiles/b"

[[consoles]]
index = 1
name = "Open Console 1"
port = 28989

[[consoles]]
index = 2
name = "Living room"
port = 29089

[[games]]
id = "graveyard-keeper"
name = "Graveyard Keeper"
dir = "/home/example/Juegos/Graveyard Keeper v1.4"
exe = "Graveyard Keeper.exe"
args = ["--windowed"]
proton = "GE-Proton11-14"

[library]
steamapps = "/home/example/.local/share/Steam/steamapps"

[discovery]
enabled = true

[details]
online = true
language = "en"
```

Background source preparation was removed: choosing a profile never starts Steam (or any source client) by itself. A source's client opens only when its game is launched and closes completely when that game ends, so every Steam opening is cold and no processes stay open between games. Existing config files that still contain a `[prepare]` section or a per-profile `prepare` key keep loading: those keys are ignored, `ocd` prints at most one warning line on stderr, and loading never rewrites `config.toml` because of them (the next explicit config change writes the file without them).

- `profiles`: registered in place. A profile is an existing directory used as the sandbox `HOME`; `ocd` never copies, moves or writes to it. Its per-profile data lives under `$XDG_DATA_HOME/open-console/profiles/<id>/`: `ocd` creates/validates `home`, `lib-upper`, `lib-work` and the image contract's `<id>/.steamapps-v2` marker, all private with no symlink components (`0700` directories owned by the host user, which the container's keep-id user namespace maps to uid/gid 1000 just like the directories the image creates; marker is an empty `0600` regular file). The profile's Steam library data lives in `lib-upper` (`compatdata/<appid>` is its own Proton prefix, `shadercache`, `workshop`, `temp`, `downloading`, `sourcemods`, `libraryfolders.vdf`); the PC's `compatdata`/`shadercache` are not visible inside profiles. Local games keep their per-profile data under `lib-upper/local/<id>/game` (writable overlay upper of the game folder), `lib-upper/local/<id>/compatdata` (the Proton prefix, `STEAM_COMPAT_DATA_PATH`) and `lib-work/local/<id>/game`; compatibilitytools.d Proton tools have per-profile writable overlays under `lib-upper/compat-tools/<tool>` and `lib-work/compat-tools/<tool>` (PC tool files remain read-only lower layers). The old `<id>/compatdata` and `<id>/shadercache` directories are unused: `ocd` never creates or deletes them; without the marker, a non-empty old `compatdata` or `shadercache` (the image's `ls -A` rule; empty directories are not legacy) is refused as `legacy_profile_layer` before writing anything, and with the marker present they are ignored. Console pick creates the marker for a fresh profile if the image touches it first; a save import creates it durably before `lib-upper` becomes non-empty. A non-empty `lib-upper` without the marker is an old-format layer and is refused by save import and `profile saves` (`legacy_profile_layer`) instead of being marked as current; a marker that is a symlink or not a regular file is also refused.
  - `id`: must match `[a-z0-9][a-z0-9_-]{0,31}` (1–32 characters; first character `a-z` or `0-9`, the rest `a-z`, `0-9`, `_` or `-`). Ids are used later as container and path components; the in-container helper applies the same rule.
  - `name`: non-empty, no control characters.
  - `home`: absolute path stored as given. Explicitly, `--home <dir>` / `home` in `POST /config/profiles` registers an existing directory in place exactly as before. When it is absent, `ocd profile add <id> --name <name>` (or `POST /config/profiles` without `home`) creates and registers the default folder `$XDG_DATA_HOME/open-console-profiles/<id>`, or `$HOME/.local/share/open-console-profiles/<id>` when `XDG_DATA_HOME` is not set (the sibling `open-console-profiles` directory of the `ocd` data directory; see ADR 0007). The profiles root and the profile folder are private (`0700`), no symlink components are created or followed (every component is opened with `O_NOFOLLOW`, creation uses atomic `mkdirat` and `O_DIRECTORY`), and an existing folder at the default path is reused only when it is a real directory owned by the current user and empty. A non-empty folder is refused with a message saying to pass it explicitly as `home`/`--home` if it is meant; a symlink, a non-directory or a folder owned by another user is refused. Nothing is silently adopted. If a registration fails after creating the default folder (for example a config write error or busy config), only the empty folders created by that call are removed; an existing folder is never deleted and no other path is touched. Removing a profile never deletes its home. The same canonical directory cannot be used by two profiles, and profile homes must not be nested inside one another; both rules apply on load and in `profile add`.
  - Resolved profile homes (symlinks resolved) must not equal or contain the user's `HOME`, and must not overlap the effective Steam library, the `ocd` data directory (`$XDG_DATA_HOME/open-console` or `~/.local/share/open-console`) or the `ocd` config directory (`$XDG_CONFIG_HOME/open-console` or `~/.config/open-console`) in either direction (equal, inside or containing). The library, data directory and config directory must not overlap each other either. These checks run on load, in `profile add`, and again right before starting a console.
  - If a registered profile home is missing at start time, that profile is simply not mounted and the console records the mounted profile ids in its container label. Picking a profile that was not mounted at console start is refused with a "restart the console" error (even if its home later returns); the other mounted profiles still work. Profiles mounted at start whose home later disappears also fail with a clear error on pick.
  - Steam tool overlay state (W4): only the Steam tools whose writable overlay `tool-dirs.sh` selects (the Proton/Steam Linux Runtime families whose directory carries `toolmanifest.vdf`, and Steamworks Common Redistributables appid 228980) may keep profile-side tool files and a profile-side manifest; games never do. When a tool overlay is first used the image records the PC's installed version in `<id>/.tool-state/<appid>.rec` (`appid`, `installdir`, `buildid` and the sorted `InstalledDepots` depot-id/manifest pairs; timestamps, `StateFlags` and `TargetBuildID` are deliberately excluded because the PC's Steam rewrites them). A pick keeps `lib-upper/common/<tool>` together with the profile's `appmanifest_<appid>.acf` only when the PC's current installed version still matches that record and the profile manifest says it is fully installed with no update half done (`StateFlags` exactly the fully-installed bit 4, `TargetBuildID` absent or equal to `buildid`). Otherwise it drops both sides for that tool, its overlay work dir `lib-work/tools/<tool>` and `downloading/<appid>` leftovers, and starts again from the PC's copy. An existing profile without a record (today's profiles) is dropped once this way; the next setup records the PC version. The record is unlinked before anything is moved, stale entries are renamed into `<id>/.tool-trash/` on the same filesystem and purged in the background or on the next pick, so a pick stays fast and an interrupted cleanup ends consistent next time. Only re-downloadable tool files are involved: game directories, game manifests (always taken from the PC), `compatdata`, `shadercache`, saves and the read-only PC library are never touched. `ocd` neither creates nor manages `.tool-state`/`.tool-trash`; the image helper does.
- `consoles`: one entry per console. The fixed console pool is 1–8 (L16), one per host input group `oc-console-1..8`.
  - `index`: console number, 1–8.
  - `name`: non-empty, no control characters. Defaults to `Open Console <index>`.
  - `port`: stored Sunshine base port. Assigned once at creation and used as stored; `ocd` never recalculates it. Removing or adding other consoles never changes it.
- `games`: optional hand-added local games (source `local`, T9/T9b). Each `[[games]]` entry:
  - `id`: same id rule as profiles (`[a-z0-9][a-z0-9_-]{0,31}`); unique among local games. Two hand-edited entries with the same id are both listed `unavailable` with a duplicate-id reason, neither is mounted, and the console still starts. Re-adding an id is refused when its profile layer holds anything besides empty directories (any file, prefix, save, symlink or special entry; the error says to use a new id to keep the old data or delete that profile layer directory to discard it); an id whose layer only has the empty folders created by a pick can be reused.
  - `name`: non-empty, no control characters.
  - `dir`: absolute path to the game folder; no `..` or control characters; on `game add` it must exist as a directory and is stored canonicalized. Its resolved path must not be the user `HOME` or contain it (folders inside `HOME`, such as `~/Juegos`, are allowed), must not overlap (equal, inside or containing) any profile home, the `ocd` data directory, the `ocd` config directory, the Steam library (except a folder strictly inside the library's `steamapps/common/` that belongs to no installed Steam app: no appmanifest `installdir` overlaps it and it is not a Steam tool folder; such a folder is mounted read-only like any other local game, and if any `appmanifest_*.acf` in the library is truncated, unreadable or otherwise cannot be parsed, folders inside `common/` are refused with a clear reason (fail closed; folders outside the library are unaffected); the library itself, `common` itself, tool folders and folders of installed Steam games stay refused), `/etc`, `/usr`, `/bin`, `/sbin`, `/lib`, `/lib64`, `/boot`, `/proc`, `/sys`, `/dev`, the runtime or system parts of `/run` (including `/run`, `/run/user`, `/run/systemd`, `/run/udev`, `/run/dbus`, `/run/oc-*`), or the XDG runtime directory, and must not be strictly nested inside another game's folder. Folders on mounted drives under `/run/media/<user>/...`, `/mnt` and `/media` are allowed. Equal folders are allowed only for distinct ids when their files exist; each game still gets its own writable profile layer. At every console start each stored folder is checked again canonically; if it is now missing, a symlink, resolves elsewhere, or overlaps one of the forbidden paths, that game is skipped with a warning and listed `unavailable`; the console still starts with the other games.
  - `exe`: path relative to `dir` using `/` separators (no absolute path, no `..`, no backslash or control characters); on `game add` it must resolve to a regular file strictly inside `dir` (symlinks escaping it are refused). Windows executables do not need the Unix execute bit. The full configured path inside `/games/<id>` is always recognized as the game even if its name matches a Wine helper (`start.exe`, `explorer.exe`, `steam.exe`).
  - `args`: optional list of arguments (at most 64, each at most 4096 bytes, no NUL). The resulting launch metadata (fields, definition fingerprint and encoded arguments) must stay within the 64 KiB metadata limit; `game add`/`game confirm` online and offline refuse arguments that exceed it with a clear reason instead of creating a permanently unlaunchable game.
  - `proton`: optional tool directory name under the PC library's `common/` or the Steam root's `compatibilitytools.d/` (must contain `toolmanifest.vdf` and `proton`; names with `/`, `\`, `:`, `,`, `.` or `..` are refused). Omitted means a sensible PC default resolved and stored by `game add`: `Proton - Experimental`, then the highest `Proton <version>` in the library, then the first compatibility tool alphabetically. `ocd` needs the tool's `require_tool_appid` manifest and that runtime's `_installdir/_v2-entry-point` in the PC library. A compatibility tool directory whose name cannot be carried safely is skipped by the console with a warning instead of failing the console.
  - `runner`: optional, default and currently only `"proton"`; other runners (emulator/native) are out of scope and rejected as unsupported.
  - `no_conhost`: optional boolean, default `false`. When true the local adapter adds `conhost.exe=d` to `WINEDLLOVERRIDES` for that game only (workaround for console programs such as `cmd.exe /c ...` that hang under Wine's console host). GUI games keep the default; ending a game never depends on this setting.
  - `state`: optional `"pending"`; omitted means `"ready"` (old config files need no migration and unchanged games stay ready). `pending` means the game was confirmed but has not passed its one-time test yet; `ocd game add` writes a ready game as before, while `ocd game confirm` writes/updates a pending one. `unavailable` is never stored in the config: it is computed from the existing strict host/folder/executable/Proton validation (and a hand-edited invalid state becomes a raw unavailable entry).
  - `reason`: optional pending reason (1–512 characters, no control characters), set by a failed test result; cleared when a test launch succeeds, a test works or the pending entry is confirmed again (a launch that errors before acceptance keeps the previous reason). It is never present on ready games.
  - `test_launched`: optional boolean, default `false`, persisted only for a test attempt in phase `launched` (the launch has succeeded and its result is not known failed) for its current definition. The in-memory `starting` phase recorded before the pick is not persisted; on daemon start it is gone, while a persisted `launched` marker is reconciled: the game gone (session idle) clears it and requires a new test, the game still observed on a console keeps it. The attempt is removed on any failure at any moment (pick, launch error/timeout, failed/ended report before or after launch returns, cancellation) and by confirm/edit when the definition changes; an identical confirm keeps an in-memory `starting` attempt but clears a persisted `launched` marker. An older attempt's completion can never promote or remove a newer one. Marker and reason writes are bookkeeping serialized with real config writes by the config file lock and are never gated or delayed by console operations; if the write itself fails (disk error), the attempt is not approvable and the answer says the game opened but the test could not be recorded. A console stop during the launch cancels the attempt with a truthful error. The internal definition fingerprint (`test_definition`) must match the current definition for approval. It is never present on ready games.
  - `detected_shortcut`: optional internal link to the identity of the detected Steam shortcut this game came from (resolved executable plus folder plus exact launch options trimmed only at ends, hashed; never an account id or Steam account directory). It is set only explicitly: confirmed id equals detected id, `--from <detected-id>` / API `from`, an existing link retained across any edit until removal or another `from`, or one exact identity match (same resolved exe, folder and parsed launch options equal to `args`). There is no guessing by name, folder, relative exe or unique-in-folder. Removing the game unhides the shortcut. Display names are not part of identity, so copies in several accounts count once whatever their names, while different option variants stay distinct.
  The game folder and PC Proton tools are read-only lower layers mounted into the console; game-folder writes, the Proton prefix and saves live in the profile's own layer per game (`lib-upper/local/<id>/{game,compatdata}`, `lib-work/local/<id>/game`, and `lib-upper|lib-work/compat-tools/<tool>` for compatibilitytools.d tools). Profiles never see each other's layers and the PC prefix is never used. Game folders and compatibilitytools.d are mounted with Podman `--mount 'type=bind,"source=...",destination=...'` so paths containing `:` or `,` work. Game-folder mounts are fixed at console start: a game added later is listed but launch says the console must be restarted; removing or changing a mounted game is refused while a console is running. Removing a game never deletes game files or saves. A name alone is a complete game in the launcher; a user cover works through the existing `<data dir>/games/local/<id>/cover.{jpg,png,webp}` path. A hand-edited `[[games]]` entry that fails to parse or fails static validation is kept raw, shown as `unavailable` with the parse/validation error in `game list`/API, and can be removed with `game remove`; entries without a usable id are listed with a positional handle `invalid-<n>` that `game remove` (and `DELETE /config/games/{id}`) accepts. Such an entry never blocks config load, `ocd`, or console start. `game add` remains strict.

  **Detected non-Steam games and pending approval (T6, S9).** On request, admin `GET /games` and `ocd game list` / `ocd game rescan` run a read-only detector over the desktop Steam's non-Steam shortcuts: `<steam root>/userdata/*/config/shortcuts.vdf` (bounded binary VDF parser in `oc-steam`) plus the Proton tool chosen in `<steam root>/config/config.vdf` `CompatToolMapping`. Stored shortcut appids are signed int32 on disk and are converted to unsigned keys; internal tool names resolve through each tool's own `compatibilitytool.vdf`/`toolmanifest.vdf` (for example `GE-Proton11-14-x86_64` in folder `GE-Proton11-14`), and Steam's own names (`proton_experimental`, `proton-stable`/`proton_stable`, `proton_hotfix`/`proton-hotfix`, `proton_<version>`) map only to installed tools: `proton_hotfix` resolves only to an installed `Proton Hotfix`, never silently to another Proton, and unhandled aliases such as `proton_next`/`proton_beta` are not guessed. An unresolved name never guesses a nonexistent or different tool and falls back to the PC default Proton with a reason saying so. No entry falls back silently to the PC default Proton. Steam files are never written and account directory names are never printed, stored, or used in ids, so no SteamID or account name appears in answers, CLI output or `config.toml`. Input files are capped at 16 MiB with bounded nesting/entries/strings; malformed or huge files are skipped without breaking the listing, one non-UTF-8 shortcut name is skipped without hiding the account's other shortcuts, and Unicode direction overrides are stripped from names. Only shortcuts with a mappable absolute Windows `.exe` path inside a folder are considered: ones that pass strict `game add` validation appear `pending` with `dir`, `exe`, `proton`, complete exact `launch_options`, parsed `args` when plain, and `detected: true`; ones that fail validation (missing executable/folder, forbidden overlap, missing Proton) appear `unavailable` with the reason; native/non-`.exe` or unmappable-drive shortcuts are left out. A shortcut whose identity matches a configured game or is linked from a confirmed game (`detected_shortcut`) is not listed twice; copies of the same identity across accounts or with different display names count once, while shortcuts differing only in launch options remain separate candidates with distinct stable slug+hash ids. Launch options are parsed as Windows-style plain arguments into `args` (quotes preserve internal spaces; backslashes are literal except Windows quote escaping) so confirming the entry as detected carries them into the game; options containing `%command%`, environment assignments, unbalanced quotes or values outside the argument limits omit `args` and say in the reason to fill them in by hand. `launch_options` carries the complete exact string (only JSON escaping for display safety, no truncation or text transformation); options larger than 16 KiB make the entry `unavailable` with a clear reason, never a silent cut. A shortcut deleted or changed after confirming never edits or removes the configured game. Detected candidates are not persisted until confirmed, and with no link nothing is hidden: both configured and detected entries stay listed. Listing detection is cached like the rest of the games scan and invalidated by metadata stamps of the Steam shortcut/config files; `POST /games/rescan` / `ocd game rescan` forces a fresh scan.

  Confirming (`ocd game confirm <id> --name ... --dir ... --exe ... [--proton ...] [--arg ...] [--no-conhost]`, `POST /config/games/confirm`) reuses the same strict validation as `game add` and writes/updates the entry as `pending`; confirming over a ready game is refused and leaves the config byte-identical. Omitting `--proton` uses the linked shortcut's resolved Proton. Linking is explicit only: confirmed id equals detected id, `--from <detected-id>` / API `from`, an existing link kept across any edit until removal or another `from`, or one exact identity match (same resolved exe, folder and parsed launch options equal to `args`). Unknown or already-linked `from` is refused with a clear reason. Without a link nothing is hidden; `game confirm` prints (and the API returns additively as `hint`/`link_hint`) the detected shortcut id(s) in the same folder and how to link with `--from`. Display names are not part of identity. Confirming/editing drops any test attempt when the definition changes, including offline edits; an identical confirm keeps a `starting` attempt (confirm clears a persisted `launched` marker as before). A test launch (`ocd game test <id> --console <n> --profile <p>`, `POST /consoles/{n}/games/{id}/test`, admin only) opens the pending game through the existing local launch path on a running console, picking the named profile only on an idle console; pending games that pass validation are mounted at console start like ready games (so a game confirmed after a console started, or a definition changed while the daemon was stopped, needs a console restart), but slots still list/launch only ready games. Every condition (running, pending/available, mounted with the same definition, no other game open, profile mounted and free or already active on that console) is checked before changing anything: a console using another profile is refused with 409 and is never switched or closed, and a second concurrent test for the same game is refused with `test_in_progress`. A test is a daemon-owned attempt with phases `starting` (in memory only, recorded before the pick) and `launched` (set only after launch succeeds if that same attempt is still current and not failed; persisted with the definition fingerprint). The whole precheck+pick+launch+record sequence runs in a daemon-owned task, so a client disconnect never skips recording or cleanup; attempt identity ensures an older completion can never promote or remove a newer attempt. Any failure at any moment (pick, launch error/timeout, failed/ended report before or after launch returns, cancellation) removes the attempt. Only `launched` with the same definition can be approved; `starting` never can. A daemon restart drops in-memory `starting` attempts; a persisted `launched` marker is kept only while the game is still observed (game gone/session idle clears it and requires a new test), while a normal exit/close before approval keeps it approvable. A ready game whose console metadata predates the fingerprint (no `definition` field) still launches normally as before, while an unreadable, symlinked, non-regular or >64 KiB metadata file refuses the launch with a clear reason instead of skipping the check; test launches require the fingerprint. The result is a separate explicit step (`ocd game test-ok <id>` or `ocd game test-fail <id> [--reason <text>]`, `POST /games/local/{id}/test-result`): it requires a `launched` attempt matching the current definition (a `starting` attempt is refused saying it is still starting); worked revalidates availability and makes the game `ready`, failed keeps it `pending` with the reason and requires another test, and either result removes the attempt. Marker and reason writes (promotion, failure cleanup, result, startup reconciliation) are bookkeeping serialized with real config writes by the config file lock and are never refused or delayed by console operations; aggregate config reads that become the daemon snapshot (reload, start, config tasks, bookkeeping) happen under the same file lock as their apply in one lock order: daemon reload lock or attempt lock may be held outside the config file lock, never acquired inside it; a write failure leaves the attempt unapprovable and says the game opened but the test could not be recorded. A console stop during the launch cancels the attempt with a truthful error, and if the stop fails the error says the stop failed. `ocd game test-ok` requires the running daemon: with it stopped it exits 1 telling to start it with `systemctl --user start ocd.service` and run the test again if needed; offline confirm/edit still work and always drop any attempt when the definition changes. `ocd` never decides a game works from process lifetime. State-only changes (pending/ready, reason, test marker) apply without remounting a running console; changing a mounted game's folder/executable/args/Proton or removing a mounted game is still refused while a console runs. `ocd game add` keeps its old behavior: hand-added games are ready at once.
  The local game log `<profile home>/.local/state/open-console/local-<id>.log` is bounded to 1 MiB by `oc-log-cap`. Activity is tracked by the launch's own session/process tree; unrelated newer profile processes and Wine's own programs identified by full Windows/Proton paths (`rundll32.exe`, `winedevice.exe`, etc.) never keep opening/running state.
- `library`: optional. `steamapps`: absolute path to the PC's Steam `steamapps` directory; defaults to `~/.local/share/Steam/steamapps`. `ocd` only mounts this directory read-only into consoles (`/run/oc-library:ro`) and never writes there.
- `details`: optional. `online`: default `true`; `online = false` turns off all online store text fetching (no network requests; cached text for the current language is still served if present; images, listing, launch and every other feature keep working offline). `language`: optional language code or provider language name (2-24 ASCII letters, digits or `-`, starting with a letter; `_` is normalized to `-`), for example `"es"`, `"pt-BR"` or `"spanish"`; each source maps it to its own language parameter. Omitted language defaults to the system locale (`LC_ALL`, `LC_MESSAGES`, `LANG`; first non-empty, non-`C`/`POSIX` value; `es_ES.UTF-8` becomes `es`, `pt_BR` becomes `pt-br`), else English. Text is fetched only by `ocd` in the background, never delaying a detail answer, one HTTP request at a time per daemon, with bounded timeout and response size, no redirects followed, and exponential backoff after failures or "no data" (30 s initial, capped at 6 h). Fetched text is stored at `<data dir>/details/<source>/<id>.json` with `language` and `fetched_at`; when new details arrive, clients receive the `game_details` event. Changing `language` makes text fetched for the old language unavailable until the new language arrives. Unknown fields and invalid language values are rejected like other config errors.
- `discovery`: optional. `enabled`: default `true`; `enabled = false` opts out of LAN announcement without affecting running consoles. When enabled, `ocd serve` publishes every running console whose Sunshine session is ready as a DNS-SD service `_nvstream._tcp` (name = the console's `name`, port = the console's stored base port, empty TXT) through the host's Avahi over the system D-Bus (`org.freedesktop.Avahi`); it is withdrawn when the console stops, crashes, is removed, or `ocd` exits, and re-announced after an `ocd` restart. Avahi or the system bus being absent never blocks a console: discovery reports `unavailable` with a reason in `ocd status` and retries with backoff. Only up, non-loopback LAN interfaces with a usable IPv4 address are announced: physical Ethernet/Wi-Fi (or a bridge/bond/VLAN backed by one), excluding container bridges, loopback, and VPN/tunnel interfaces; the default route interface is ordered first. Names longer than 63 UTF-8 bytes are truncated for the announced label only; Avahi's alternative-name flow handles collisions. Nothing from Avahi or D-Bus is mounted into a console, and the `[discovery]` change is applied by config reload.

Unknown fields, duplicate profile ids, duplicate console indexes, duplicate or overlapping console port blocks, equal or nested or host-overlapping profile homes and invalid values are all rejected on load with an `ocd: invalid config <path>: ...` message. An invalid file is never overwritten.

## Port allocation

Console `n` uses base port `28989 + 100 * (n - 1)` (28989, 29089, …). One Sunshine uses a block around its base, so creating a console checks the whole block `base-5..=base+21` (TCP and UDP, IPv4 and IPv6 where available). Stored blocks that overlap each other are rejected on load.

- The fixed pool of 8 consoles uses bases 28989–29689 and blocks 28984–29710, below the default Linux ephemeral port range (`32768–60999`). Outbound sockets (for example a browser using QUIC/UDP) therefore cannot take a console port between starts and make the console refuse to start at random (L33). The old 49289-based scheme was inside the ephemeral range and is no longer assigned to new consoles; loaded configs still use their stored port.
- Creation picks the lowest index not already in the config whose block is free on the host. A busy block is skipped and its index and busy port are reported on stderr.
- A port counts as busy when a TCP listener or a bound UDP socket uses it. On Linux this is read from `/proc/net/tcp`, `/proc/net/tcp6`, `/proc/net/udp` and `/proc/net/udp6`. The pool deliberately avoids the ephemeral range instead of treating ephemeral collisions as normal.
- If the host's `/proc/sys/net/ipv4/ip_local_port_range` covers or overlaps a console block, the busy-port error (both `console add` skips and `console start` failures) says so and names `net.ipv4.ip_local_reserved_ports` as the remedy: reserve the block there (for example `net.ipv4.ip_local_reserved_ports = 28984-29010`).
- The config lock is held during the host port probe, so the probe and the config update are one serialized step.
- When no index is left the command fails with a clear error. Starting a console also rechecks its whole block on the host and names the busy port if it cannot start.
- Stored ports are trusted on load; the formula is only used when creating a new console. Reusing a deleted console's index is harmless because each console later keeps its own Sunshine identity.
- The Sunshine web UI port (`base+1/tcp`) is published on `127.0.0.1` only; the other published ports use the console block as before.
- Console containers carry labels for the console index, a random instance id, the profiles mounted at start, the valid ready and pending local games mounted at start (`open-console.games`, comma-separated ids; slots still list and launch only ready ones, pending exist only for the admin test launch) and a separate container-contract version (`open-console.contract`, currently `4`). The image also declares its contract (`OC_IMAGE_CONTRACT=4`, label `open-console.contract=4`); `ocd` inspects the image label and passes `OC_CONTRACT=4` before starting, and the image refuses to run with a missing or different contract, so an old image with new `ocd` or a new image with old `ocd` both fail clearly and say to rebuild the image. Contract 4 is required because a new image sending the T11 `stage`/`progress` game-state fields to an old `ocd` would have every report rejected (unknown fields), not merely lack stages. Mounts fixed at start also include `/run/oc-games-meta` (launch metadata), `/run/oc-compat-tools` (the PC Steam root's `compatibilitytools.d`, or an empty directory) and `/run/oc-games/<id>` read-only per local game; profiles and the session detach these views, and each profile mounts its own game overlays at `/games/<id>` and prefixes at `/local-games/<id>/compatdata`, with read-only metadata at `/local-games/config`. The package version label is informational. A contract mismatch refuses a new console start with a clear rebuild instruction; stopping, releasing and rechecking existing containers still work after an `ocd` upgrade. Only definitely ended states (`exited`, `dead`, `created` that never ran, or absence) count as stopped leftovers and are removed by id on start or stop. `stopping`, `removing`, `paused`, `restarting`, `initialized` and unknown/missing status are `Unknown`: profiles stay held, start refuses without removing the container, and events/backoff resolve it once the container is gone. With no tracked entry, start and stop inspect by name and adopt a labelled container (such as a late `podman run` finishing after a restart); a foreign container with the same name is refused untouched.
- Before starting console `n`, `ocd` creates `$XDG_RUNTIME_DIR/open-console/consoles/<n>/` with mode `0700` and mounts that directory read-only at `/run/oc-api` inside console `n` only. The slot socket is `ocd.sock` inside it. Profile processes never see `/run/oc-api`.
- `ocd` computes the container input group id (`OC_SLOT_GID`) from the host group `oc-console-<n>` in `/etc/group`, the user's uid/primary gid from `/etc/passwd` (falling back to `id -un`, `id -u`, `id -g` when there is no passwd entry) and all their `/etc/subgid` ranges (matched by user name or numeric uid). It follows the host mapping of `podman run --userns=keep-id --user 0`: host subgid gids at offset `O` in the concatenated ranges (file order) map to container gid `O` when `O < primary_gid`, and to `O + 1` when `O >= primary_gid` (the primary gid occupies the container gid slot at `primary_gid`). A host group equal to the primary gid is refused. See `images/console/host/README.md`; the host setup installs the groups once.

## Firewall helper (console ports)

`ocd` and the daemon stay unprivileged: the user's CLI (never the daemon or
anything inside a console) runs the installed helper
`/usr/lib/open-console/oc-firewall` through `/usr/bin/pkexec` with fixed
absolute paths, exact argv (`<helper> <verb> <n>`) and the inherited terminal
so that a text polkit agent can prompt for the system password. There is no
firewall endpoint in the local API (admin or slot); see `docs/API.md`.
The helper accepts only console numbers `1..=8`, computes the seven published
ports itself and edits only its own exact tagged rules; install it and its
polkit policy once with the commands in `crates/oc-firewall/README.md`. The
policy uses `auth_admin` for every session (no `auth_admin_keep`, since each
CLI invocation is a separate process). Its complete contract, backend rules
(ufw rules read from `ufw show added` in chain order, exact-tag ownership,
conservative deny/reject/limit conflict detection, specification deletes with
the exact comment and disabled-ufw close, firewalld tagged direct rules that
never touch rich rules and honest non-zero close when stopped, raw
nftables/iptables reported unmanaged), network detection (physical devices and
bridges/bonds/VLANs with a physical member; container/VM/tunnel/VPN/USB-tethering
exclusions), limits (custom chains outside ufw's own rules such as
`before.rules` or Docker are not evaluated) and exit codes live in
`crates/oc-firewall/README.md` and ADR 0004.

- `ocd console add` opens the new console's ports after the console is created;
  `ocd console remove <n>` closes them after the console is removed. Both
  accept `--no-firewall` to skip this step.
- A firewall failure never undoes or fails the console operation: `console
  add`/`remove` keep exactly their existing stdout and exit code, and print one
  clear stderr line with the reason and the exact `ocd console firewall <n>
  open|close` command to retry. When the helper is not installed there is no
  pkexec prompt; the message includes the exact install commands.
- `ocd console firewall <n> open` requires that console `n` exists in the
  config (existing consoles created before the helper was installed are opened
  with it). `close` and `status` accept any valid console number `1..=8`,
  including a console that no longer exists, so cleanup works from the CLI.
- `open` refuses to replace or delete conflicting user firewall rules: any
  deny/reject/limit rule that may cover a published port from the LAN and
  precedes the effective allow (bare port, range, list, app profile, source
  port/app, destination, interface, route/out or unparsable form; ufw; source
  ports/apps restrict allows and denies match by destination ports, any when
  absent), or a drop/reject rich rule (firewalld) makes the helper exit `5`
  naming the rule, changing nothing. Plain user ufw allows with an explicit
  IPv4 source (including `ufw allow from <subnet>`) are left in place and
  reported as already allowed; `close` leaves them too. A source-less allow
  (including IPv6-only leftovers) never satisfies a port: `open` adds its own
  rule and leaves the user rule byte-identical; source-less denies still
  conflict. Unrelated rules for other ports, other private subnets, or a
  foreign shape reusing our tag do not make the state `partial` and are never
  deleted. Custom chains outside ufw's own rules (`before.rules`, Docker, other
  tables) are not evaluated.
- With ufw installed but disabled, `close` first removes stored tagged rules
  with `ufw show added` and verifies them without enabling ufw, whatever other
  firewall is active or detected (including an unmanaged raw drop), and with
  firewalld active clears both; it never advises adding rules for `close` and
  reports remaining rules with a non-zero exit. With firewalld stopped, `close`
  reports honestly that stored permanent rules were not removed or verified and
  exits non-zero unless it can establish through `firewall-offline-cmd` that
  none of ours remain. Rollback derives undo from observed state, including a
  rule saved by a failed or timed-out `ufw allow`; a newline in a comment fails
  safe, and a root actor adding the identical rule during `open` is a
  documented race.
- `status` first runs the helper directly without root (read-only). If it exits
  `6` (the only reason is "status requires root"), `ocd` reruns it through
  `pkexec` for the authoritative answer, which may prompt for a password. Any
  other non-zero exit (including `1`, a real tool failure) is reported as a
  failure without prompting. Output is the helper's stable tab-separated
  `console`, `backend` and `state` lines; a `state	blocked` result is also
  explained with a clear stderr line naming the console.
- Explicit `console firewall` failures exit `1` (`0` success, `2` usage);
  cancelled authentication (`pkexec` 126), no authorization/agent (`pkexec` 127),
  helper exit `3` (unmanaged firewall), `4` (partial change), `5` (conflict with
  a user firewall rule), `6` (root required) and other failures are named in
  stderr with the retry command.
- Rules added by hand following `docs/FIRST-RUN.md` section d with the
  `open-console console <n>` comment tag and exact expected form are recognised
  by the helper: `open` reuses them, `status` reports `open`, and `close`
  removes them.

## Profile saves and imports

`ocd profile import-saves <profile> <source> <game> [--replace] [--from <dir>]` copies the PC's Steam Proton prefix `<library>/compatdata/<appid>` (source `steam`) or an explicit PC prefix directory (source `local`, requiring `--from <dir>`, absolute, no `..`, a real directory that contains a real `pfx` directory) into one profile's `lib-upper/compatdata/<appid>` or `lib-upper/local/<game>/compatdata` through the admin API (`POST /profiles/{id}/import-saves`). A failed copy leaves no partial prefix or temporary sibling; an empty `compatdata` left by a pick is treated as absent. Prefix-in-use checks use real use (environment, working directory, executable path or open file descriptors under the prefix), never a path that merely appears in a process's command line. `ocd profile saves <profile>` lists games with profile data (prefix size) plus installed Steam games and configured local games, with PC import availability (`GET /profiles/{id}/saves`); local entries report `pc_has_data = false` because their import is always explicit. Import requires a running daemon; `profile saves` works with the daemon or locally without one. Both are read-only on `profile saves`: a fresh profile (no layer, empty `lib-upper` and missing or empty old `compatdata`/`shadercache`) lists normally and creates nothing; a legacy non-empty `lib-upper`, or non-empty old `<id>/compatdata`/`<id>/shadercache`, without `.steamapps-v2`, or a symlink/non-regular marker, is refused with a clear error. A local import copies the whole PC prefix directory (including `pfx`) with the same reservations, replace/backup, skipped special files, symlink and PC-in-use guarantees; the PC prefix is never modified.

- The profile is reserved for the whole copy (`in_use`/`importing saves`); picks, switches and other imports wait/refuse (`409 profile_in_use`), and config removals/changes/library changes needing the profile are refused until the copy ends.
- Refused when the profile already has data unless `--replace` (old prefix moved to `<appid>.old-<timestamp>` in `lib-upper/compatdata` and never deleted), when the PC has no prefix, when a same-user process on the PC is using that prefix (cheap `/proc` check of `STEAM_COMPAT_DATA_PATH`/`WINEPREFIX` and command line, compared by canonical path and device/inode so symlink and `//` aliases match; checked again immediately before the final swap/rename), when a non-empty `lib-upper` or non-empty old `<id>/compatdata`/`<id>/shadercache` has no `.steamapps-v2` marker (legacy layer, refused before writing anything; empty old dirs are not legacy and are ignored when the marker exists), when the marker is a symlink/non-regular file, or when space is insufficient (checked first, before creating the marker or directories).
- Copies into a temporary `-new-` sibling, preserves modes and mtimes, copies symlinks as symlinks without following them, skips sockets/FIFOs/devices with a warning, attempts reflinks (`FICLONE`) and never writes to the PC library. The copied tree is synced before it can replace the old prefix; on replace the swap marker is written and fsynced with its directory before the exchange and each exchange/rename is followed by a directory fsync. The marker records the old prefix inode and the staged new copy inode; recovery compares inodes only (not device numbers, which can change across a reboot on btrfs) and deletes a temp only when it is proven to be the recorded new copy while the final/restored backup is the recorded old prefix; previous-format markers without the new inode and every unproven combination preserve the temp as `<appid>.old-<timestamp>` instead. Interrupted copies leave the old state untouched. On the next import, a `-new-` sibling is provably an unfinished new copy (only complete copies are renamed to `-ready-` before any exchange) and is cleaned; any ambiguous sibling (ready, legacy or other `.oc-import-<appid>-...`) found when the marker is missing, empty, truncated or invalid is preserved as `<appid>.old-<timestamp>` instead of deleted, because after an exchange it can be the only copy of the old prefix. A valid marker recovers old data after a crash during replace.
- Other routes stay responsive; client disconnect does not cancel a running import. `ocd profile import-saves` prints that it is working and has no client timeout (a copy can take minutes).
- This covers Steam Proton prefixes only: native Linux games keep saves in the profile HOME (not copied), and Steam Cloud games may sync by themselves.

## Writes, locking and permissions

Every change (adding/removing a profile or console) holds an exclusive lock (`open-console/.config.lock`) over the full read-modify-write, including the host port probe during `console add`. Concurrent writers are serialized, so no update is lost. The new config is written to a temporary file in the same directory, fsynced, and renamed atomically over `config.toml`.

- Config directory: mode `0700` when `ocd` creates it.
- `config.toml`: mode `0600`.
- Lock file: mode `0600`.

Rejected input leaves `config.toml` byte-identical.

With a daemon running, the daemon is the only writer of `config.toml`: `profile add`, `console add` and `console remove` send the change to the daemon over the admin socket (`/config/profiles`, `/config/consoles`, `/config/consoles/{n}`), which validates it, writes the file atomically and applies it in memory under one lock. A refused change never reaches the file; killing the CLI mid-request cannot leave a partial config (the daemon either does not start the change or completes it). If the daemon is killed after the atomic write and before applying it in memory, the file is already valid and the next daemon applies it on startup. External edits of `config.toml` followed by `POST /config/reload` still work as documented.

Before the first successful rebuild, additions are accepted and removals or changes of existing entries are refused. While a console operation is in flight, additions are accepted and removals/changes are refused with `409 config_in_use` (busy). Without a daemon the CLI writes the file directly as before.

## Daemon runtime and environment

`ocd serve` owns the per-user runtime directory `$XDG_RUNTIME_DIR/open-console/` (mode `0700`, socket files `0600`):

- `ocd.sock`: admin API socket; `ocd.lock`: single-daemon lock file.
- `consoles/<n>/ocd.sock`: slot API socket, host directory mounted read-only at `/run/oc-api` in console `n`.

`XDG_RUNTIME_DIR` itself must exist as a directory owned by the current user with mode `0700` (not accessible by group or others); `ocd` refuses it otherwise. A second daemon for the same runtime directory fails with `another ocd daemon is already running for this user`. At a socket path only an existing socket owned by the current user that is dead (`ECONNREFUSED`) is replaced after taking the lock; a regular file, symlink, directory, foreign socket or live socket is an error and is left untouched. `SIGTERM`/`SIGINT` stop the daemon cleanly and leave console containers running.

The daemon runs at most one operation per console at a time (admin, slot and background recheck), with priority: admin start/stop/release wait behind the one running operation (bounded by that operation's timeouts) and block new slot/recheck requests while pending; a slot can delay admin by at most its one running operation; background rechecks give each inspect/status command a 5 s timeout and abort between steps when a user operation is pending. Other busy requests get `409 console_busy`, the blocking thread pool is bounded to `32` threads, and read routes never wait on an operation. Concurrent requests per slot socket are bounded to `2` (excess waits asynchronously); the game-list scan is single-flight, cached with its serialized response body (revalidated at most every 2 s by stat of the library directories and `libraryfolders.vdf`, maximum age 30 s), and waiting never occupies a blocking thread. WebSocket messages and frames are limited to `1024` bytes; larger sends close the client. Events are published when a reservation is taken and when it ends, whatever the outcome; a slot receives library warnings only for its own console.

Container death/stop detection is event-driven through one long-lived `podman events --format json --filter label=open-console.console` child, which is restarted with backoff if it ends and killed with the daemon (including `SIGKILL` through a parent-death signal). Promised cleanup/state podman clients (`podman stop`, `rm -f`, `run`, `exec pick/stop`) deliberately survive daemon death and finish on their own (bounded by `-t` or the helper timeout, never looping) so a stop is not left stuck in `stopping` (a restarted daemon reads `State.Status=stopping` as `Unknown` and keeps profiles held until it disappears); short reads, `exec status`, `exec launch` and the events stream are killed with the daemon. The periodic safety pass runs every 30 s for `Active` and running idle consoles; `Unknown` consoles use a faster backoff from 2 s up to 30 s. Library change checks read manifests only, at the 30 s pass and after a pick.

The following test/development overrides are honored only in debug builds (`cargo test`/`cargo build`); release binaries ignore every `OCD_*` variable and use the defaults:

| Variable | Meaning (debug/test builds only) |
| --- | --- |
| `OCD_RECHECK_INTERVAL_MS` | Slow safety recheck interval in ms (default `30000`, minimum `10`; a short value also shortens the first `Unknown` retry) |
| `OCD_BACKGROUND_TIMEOUT_MS` | Background recheck inspect/status command timeout in ms (default `5000`, minimum `20`) |
| `OCD_GAMES_CACHE_TTL_MS` | Games library cache validation interval in ms (default `2000`, minimum `10`) |
| `OCD_GAMES_CACHE_MAX_AGE_MS` | Maximum games cache age in ms before a rescan (default `30000`, minimum `10`) |
| `OCD_DETAILS_URL` | Debug-only base URL replacing `https://store.steampowered.com/api/appdetails` for game text fetch (tests point it at a local fake HTTP server; release builds ignore it) |
| `OCD_DETAILS_BACKOFF_MS` | Initial retry backoff after a failed or "no data" details fetch in ms (default `30000`, minimum `10`; doubles up to `21600000`) |
| `OCD_DETAILS_TIMEOUT_MS` | Timeout for one details HTTP fetch in ms (default `5000`, minimum `50`) |
| `OCD_DETAILS_MAX_AGE_MS` | Maximum stored details age in ms before a background refresh (default `604800000`, minimum `10`) |
| `OCD_EVENTS_BACKOFF_MS` | Initial `podman events` restart backoff in ms (default `250`, minimum `10`) |
| `OCD_REBUILD_BACKOFF_MS` | Initial rebuild retry backoff in ms (default `100`, minimum `10`) |
| `OCD_READ_TIMEOUT_MS` | Request read timeout in ms (default `5000`, minimum `20`) |
| `OCD_MAX_CONNECTIONS` | Maximum concurrent connections per socket (default `64`) |
| `OCD_EVENT_QUEUE_CAPACITY` | Bounded event queue per WebSocket client (default `16`) |
| `OCD_CLOSE_GAME_TIMEOUT_MS` | Client-side `close-game` command/wait limit in ms (default `90000`, minimum `20`; above the image's 10 s game wait + 60 s client-close bound + 6 s TERM/KILL escalation) |
| `OCD_PODMAN`, `OCD_IMAGE` | Podman binary and image overrides |
| `OCD_HOST_DEV`, `OCD_UHID`, `OCD_GPU_DEVICE` | Host device overrides (empty `OCD_UHID`/`OCD_GPU_DEVICE` disables) |
| `OCD_GROUP_FILE`, `OCD_SUBGID_FILE`, `OCD_PASSWD_FILE`, `OCD_USER`, `OCD_ID_COMMAND` | Host identity resolution overrides |
| `OCD_LIB32_BINDS` | Colon-separated 32-bit library binds (`""` disables discovery) |
| `OCD_INSTANCE_ID`, `OCD_PORT_PROBE=free` | Deterministic instance id / port probe for tests |
| `OCD_IP_LOCAL_PORT_RANGE_FILE` | Override path of `/proc/sys/net/ipv4/ip_local_port_range` for tests |
| `OCD_TEST_LIBRARY_SCAN_DELAY_MS` | Artificial delay in the game-list scan for single-flight/flood tests |
| `OCD_TEST_IMPORT_PAUSE_MARKER`, `OCD_TEST_IMPORT_PAUSE_STAGE` | Debug-only pause marker path and stage (`copy`, `after-copy`, `after-exchange`) for import interruption/disconnect tests |
| `OCD_TEST_IMPORT_FAIL_AFTER_ENTRIES` | Debug-only simulated ENOSPC after that many copied entries |
| `OCD_TEST_IMPORT_AVAILABLE_BYTES` | Debug-only override of available destination bytes for free-space tests |
| `OCD_DISCOVERY_TICK_MS`, `OCD_DISCOVERY_BACKOFF_MS` | Discovery reconcile tick and initial retry backoff in ms (defaults `5000` and `250`, minimum `10`) |
| `OCD_TEST_AVAHI_BUS_ADDRESS`, `OCD_TEST_LAN_INTERFACES` | Debug-only discovery test overrides: private D-Bus address and comma-separated LAN ifindexes (release builds ignore them; tests always point at a private bus or a dead socket) |
| `OCD_PKEXEC`, `OCD_FIREWALL_HELPER` | Debug-only paths for pkexec and the firewall helper (defaults `/usr/bin/pkexec` and `/usr/lib/open-console/oc-firewall`; release builds ignore them and tests always point at recording fakes) |
| `OCD_TEST_NVIDIA_VERSION_FILE` | Debug-only path to a file in `/proc/driver/nvidia/version` format for `ocd doctor` |
| `OCD_TEST_CDI_ETC_DIR`, `OCD_TEST_CDI_RUN_DIR` | Debug-only CDI spec directories for `ocd doctor` (defaults `/etc/cdi` and `/var/run/cdi`) |
| `OCD_TEST_UDEV_RULE_PATH` | Debug-only installed console-input udev rule path for `ocd doctor` |
| `OCD_TEST_UHID_RULE_PATH` | Debug-only installed `71-open-console-uhid.rules` path for `ocd doctor` (default `/etc/udev/rules.d/71-open-console-uhid.rules`) |
| `OCD_TEST_POLKIT_POLICY_PATH` | Debug-only installed polkit policy path for `ocd doctor` |
| `OCD_TEST_SYSTEMD_UNIT_PATH`, `OCD_TEST_SYSTEMCTL` | Debug-only colon-separated user service unit candidate paths and `systemctl` binary for `ocd doctor` (defaults check the XDG user unit, `/usr/lib/systemd/user/ocd.service` and `/etc/systemd/user/ocd.service`) |
| `OCD_TEST_DOCTOR_TIMEOUT_MS` | Debug-only command timeout in ms for `ocd doctor` external commands, firewall check and daemon probe (default `5000`, minimum `10`) |

`ocd doctor` also honours the existing `OCD_PODMAN`, `OCD_IMAGE`, `OCD_UHID`, `OCD_GROUP_FILE`, `OCD_SUBGID_FILE`, `OCD_PASSWD_FILE`, `OCD_USER`, `OCD_ID_COMMAND`, `OCD_LIB32_BINDS`, `OCD_FIREWALL_HELPER`, `OCD_TEST_AVAHI_BUS_ADDRESS`, `OCD_TEST_LAN_INTERFACES` and `OCD_TEST_IMPORT_AVAILABLE_BYTES` overrides; release builds ignore all of them.

## Commands

```bash
ocd serve
ocd status
ocd doctor [--json]
ocd profile add <id> --name <name> [--home <abs dir>]
ocd profile list
ocd profile import-saves <profile> <source> <game> [--replace] [--from <dir>]
ocd profile saves <profile>
ocd game add <id> --name <name> --dir <dir> --exe <relative path> [--proton <tool>] [--arg <a>]... [--no-conhost]
ocd game confirm <id> --name <name> --dir <dir> --exe <relative path> [--proton <tool>] [--arg <a>]... [--no-conhost]
ocd game list
ocd game rescan
ocd game test <id> --console <n> --profile <profile>
ocd game test-ok <id>
ocd game test-fail <id> [--reason <text>]
ocd game remove <id>
ocd console add [--name <name>] [--no-firewall]
ocd console list
ocd console remove <n> [--no-firewall]
ocd console firewall <n> open|close|status
ocd console start <n>
ocd console stop <n>
ocd console recheck <n>
ocd session pick <n> <profile>
ocd session release <n>
ocd session launch <n> <source> <id>
ocd games
```

- `doctor [--json]` takes no other arguments. Without `--json` it prints one tab-separated line per check: `<ok|warn|fail|skip>\t<check>\t<found>` plus a fourth field with the fix or check command for `warn`, `fail` and `skip`. With `--json` it prints one versioned JSON document on stdout (`version: 1`) with the same checks in the same order, each with `id`, `status`, `found`, `fix` (the human fix/check text exactly as the fourth column, or `null` for `ok`) and `commands` (an array of exact runnable commands, possibly empty):

  ```json
  {
    "version": 1,
    "checks": [
      {
        "id": "stale_cdi",
        "status": "warn",
        "found": "CDI spec '/etc/cdi/nvidia-old.yaml' names 620.70.06 but loaded driver is 620.85.02; ...",
        "fix": "remove the stale file with: sudo rm /etc/cdi/nvidia-old.yaml",
        "commands": ["sudo rm /etc/cdi/nvidia-old.yaml"]
      },
      {
        "id": "daemon",
        "status": "warn",
        "found": "daemon is not running",
        "fix": "start it with: systemctl --user start ocd.service",
        "commands": ["systemctl --user start ocd.service"]
      }
    ]
  }
  ```

  Human text and `commands` come from the same structured source: `commands` never repeats prose, and paths in commands are quoted so each command runs exactly in both bash and fish (for example `sudo rm '/etc/cdi/a b.yaml'` or `sudo rm '/etc/cdi/it'\''s.yaml'`). Commands are only the exact commands named by the check; a fix that offers alternatives (such as removing one of two conflicting CDI specs) or only prose has an empty `commands` array. Exit code and stderr are the same with and without `--json` (exit `1` prints the same one `ocd: doctor found ...` stderr line), and all printed human fields are sanitized in one place so tabs, newlines and other control characters in errors or paths never break the one-line format; a closed stdout pipe does not panic. Check names are stable: `config`, `profiles`, `library`, `image`, `nvidia_driver`, `cdi`, `stale_cdi`, `lib32`, `gamepad_groups`, `gamepad_subgid`, `uhid`, `udev_rule`, `firewall_helper`, `firewall_policy`, `firewall_ports`, `discovery`, `nvenc`, `disk_space`, `service`, `daemon`. All checks always run, even when the daemon is stopped or the config is invalid. It is read-only: it never changes anything, never asks for a password (never runs `pkexec`/`sudo`, so firewall port state is `skip` naming `ocd console firewall <n> status` when it needs root), never starts Steam or a console and never touches a running console.
  - `nvidia_driver` reads the loaded version only from the `NVRM version:` line and accepts two- and three-part versions (for example `550.78` and `620.85.02`).
  - `image` distinguishes a missing image (exit 1 from `podman image exists`, suggesting a rebuild) from missing, broken or timed-out Podman (which never suggests a build). `lib32` runs pacman with `LC_ALL=C`: pacman exit 1 saying `error: package 'lib32-nvidia-utils' was not found` is reported as missing libraries with `sudo pacman -S lib32-nvidia-utils`; any other pacman failure or timeout stays cannot check. Doctor keeps every file pacman lists under `/usr/lib32/` so a listed but missing file is a `fail` naming it (even when all listed files are missing, it reports the missing file rather than claiming the package is not installed); the console start path still calls pacman without that locale override and bind-mounts only existing files.
  - CDI specs are read from `/etc/cdi` and `/var/run/cdi`, only files ending in `.yaml` or `.json` (backups such as `nvidia.yaml.bak-...` are ignored). JSON is parsed with `serde_json` and YAML with `serde-saphyr`, both deserializing into `serde_json::Value`; there is no custom YAML line reader. Only `hostPath` values from top-level and per-device `containerEdits` are collected, never `containerPath`. `cdi`, `stale_cdi` and `nvenc` share one precedence analysis: `/etc/cdi` is read first and `/var/run/cdi` later, so for the requested device (`nvidia.com/gpu=all`) the later directory wins. Two specs in the same directory defining `nvidia.com/gpu=all` make Podman fail to resolve it, so `cdi` fails naming both files and asks to remove one; `stale_cdi` then skips pointing to `cdi`. A stale effective spec is a `fail` whose fix regenerates the spec in the effective directory (so a stale `/var/run/cdi` spec is not shadowed again from `/etc/cdi`). A stale lower-priority spec overridden by a valid higher-priority one is only a `warn` with `sudo rm <file>`, so doctor still exits `0`; a stale spec that only defines other devices (for example an old GPU UUID) is at most a `warn` because it does not affect `nvidia.com/gpu=all`. An unreadable, invalid or non-CDI other `.yaml`/`.json` file (empty, comments only, `null`, `{}`, a scalar, or an object without `kind`) is a `warn` naming that file in `stale_cdi`, with `cdi` still `ok`, whenever a valid spec still provides `nvidia.com/gpu=all`; it is a `fail` only when no valid spec remains. A valid CDI spec of another kind (another vendor) is ignored. `nvenc` only checks that the effective NVIDIA CDI spec includes an existing `libnvidia-encode.so`; its line reports that the library is present for the loaded driver and that real encoding is not tested by doctor, never claiming encoding works from library presence alone.
  - `uhid` judges real access to `/dev/uhid` with `access(2)` `R_OK|W_OK`; a device that exists but is not readable and writable by the current user is a `fail` whose fix gives the install commands for `images/console/host/71-open-console-uhid.rules` (that rule has not been tried on a real host yet and may need a reboot when the `uhid` module is not loaded). If the installed rule already equals the shipped one but access is missing, the fix says to log in locally on the PC or reboot instead of reinstalling it; access exists only during an active local session (a console started before login with linger or only over SSH has no controllers; see `docs/FIRST-RUN.md`).
  - `firewall_ports` checks each configured console with the shared command timeout (5 s by default) and a total time budget of one timeout: after the first timeout it stops asking the helper and reports the remaining consoles as not checked, so this check adds at most 5 s. The `daemon` probe is also bounded by that timeout and sends one real `GET /status` request, so an accepting daemon that never answers is reported as cannot check instead of `ok`. The user lookup runs once per doctor run (at most three bounded `id` calls only when the user is missing from `/etc/passwd`).
  - `service` finds a user unit in the XDG user directory, `/usr/lib/systemd/user` or `/etc/systemd/user`; an empty or relative `XDG_CONFIG_HOME` falls back to `$HOME/.config` like the config loader. A missing user bus or `systemctl` error is a `warn` saying cannot check, never not running; only a known inactive/failed state is a failure.
  - The daemon check works with the daemon stopped and reports it as a warning. It exits `0` when there is no `fail` (warnings and skips allowed) and `1` with one `ocd: doctor found <n> failing check...` stderr line otherwise. Every external command is bounded by the command timeout (5 s by default; `OCD_TEST_DOCTOR_TIMEOUT_MS` in debug builds).
- `profile add` registers the existing directory given with `--home`, or without it creates and registers the private default folder described above and prints `added profile '<id>'`. The admin API response of `POST /config/profiles` additively returns the home used inside `profile` (`{"profile":{"id","name","home"}}`); `GET /profiles` still omits homes on both admin and slot sockets. Removing a profile never deletes its home.
- `profile list` prints tab-separated `id`, `name` and `home`.
- `profile import-saves` prints `importing saves for profile ...` before waiting, then `imported <source>:<id> into profile ...` (and `previous data moved aside to <sibling>` on replace); skipped special files are warnings on stderr. `profile saves` prints tab-separated `name`, `source`, `id`, `size` and `yes`/`no` for PC import availability.
- `game add` prints `added game '<id>'` and accepts `--no-conhost` (optional per-game conhost workaround); the game is ready at once. `game confirm` has the same options plus `--from <detected-id>`, validation and pending behavior; without a link it also prints a hint naming same-folder detected shortcut id(s) and `--from` when present. `game list` prints tab-separated `id`, `name`, canonical `dir`, `exe` and `proton` (`-` if unset), appending `pending` (and the stored reason if any) for pending games, `unavailable` and a reason for unavailable ones (including raw invalid `[[games]]` entries; entries without a usable id get a listed `invalid-<n>` handle), and a final `detected` marker for unconfirmed detected shortcuts; it also runs read-only shortcut detection, so detected games appear without a daemon. `game rescan` forces a fresh admin scan (`POST /games/rescan`) and prints the same rows (local fallback without a daemon). `game test` starts the admin-only test launch on a running console/profile and prints `started test launch for game '<id>' on console <n> with profile '<p>'`; `game test-ok` prints `game '<id>' is ready` and requires the running daemon (with it stopped it exits 1 telling to start it with `systemctl --user start ocd.service` and run the test again if needed; with the daemon running it refuses with a clear message when the attempt is still starting, when no attempt is known to have launched, or after a launch error/restart with the game gone); `game test-fail` prints `game '<id>' stays pending: <reason>` (default reason `the test launch did not work`) and writes the reason through the daemon or directly when no daemon runs. `game remove` prints `removed game '<id>'` and also removes an invalid raw entry (by its listed handle when it has no usable id). Validation failures exit 1 and leave `config.toml` byte-identical; a bad hand-edited entry never locks out `ocd` or console start. With a daemon running, `game add`/`game confirm`/`game remove`/test results go through the daemon (`/config/games`, `/config/games/confirm`, `/games/local/{id}/test-result`); removal or definition changes are refused while a running console has the game mounted (`config_in_use`), while a pending→ready or test-marker state change applies without remounting. `console start` prints `started console <n>` on stdout and any skipped-game warnings as `ocd: warning: ...` on stderr.
- `console list` prints tab-separated `index`, `name` and base `port`, ordered by `index`.
- `console firewall <n> open|close|status` runs the installed `oc-firewall` helper through `pkexec` as described under "Firewall helper (console ports)".
- `status` prints the existing `ready`, `rebuild_error`, `version`, profile and console lines, then additive discovery lines: `discovery\t<state>` (with the reason as a third field when unavailable) and `discovery_console\t<index>\t<name>\t<state>\t<announced name or ->` per running console. Discovery states: `disabled`, `idle`, `unavailable`, `announcing`, `partial`, `announced`. When a console has a tracked game, its `game\t<index>\t<source>\t<id>\t<state>` line appends the optional `stage` and `progress` columns when known (`game\t1\tsteam\t332310\tclosing\tclosing_client`).
- `status`, `console start|stop|recheck`, `session pick|release|launch` and `games` talk to the running daemon over the admin socket (see `docs/API.md`).
- `profile add`, `console add` and `console remove` go through the running daemon (which validates, writes and applies the change and reports refusals) and never write the file from the CLI while it runs; without a daemon they write the config file directly exactly as before.

Exit codes: `0` success, `2` usage error, `1` any other failure (including no daemon running). Results go to stdout; errors go to stderr prefixed with `ocd: `.
