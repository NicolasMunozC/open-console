# Open Console

Turn a Linux gaming PC into a console for the whole house. Each TV, phone or handheld gets its own isolated session, streamed with [Sunshine](https://github.com/LizardByte/Sunshine) to an unmodified [Moonlight](https://moonlight-stream.org/) client; each player picks a profile with their own accounts and saves; the games are installed once and shared. The desktop keeps working while sessions run.

**Status: early development.** Phase 0 (spikes) is done: rootless Podman slots with headless labwc, Sunshine and NVENC; two Steam accounts playing at once; per-slot audio and gamepads. Phase 1 (one remote session with the `ocd` daemon and a console launcher) is in progress. Nothing here is ready to install.

## Documents

- `plan.md`: vision, requirements, architecture and roadmap (Spanish).
- `docs/spikes/`: phase-0 evidence; `docs/adr/`: decisions.
- `docs/API.md`: the `ocd` local API (HTTP/1.1 + WebSocket over Unix sockets, exact schemas, error codes and events).
- `docs/CONFIG.md`: `ocd` configuration format and port allocation.
- `docs/FIRST-RUN.md`: first real run on the PC (host setup, install, firewall, Moonlight, launch); installs `packaging/systemd/ocd.service`, the systemd user unit for `ocd serve`, and the desktop app unit/menu entry that starts with the session (`packaging/systemd/open-console-desktop.service`, `packaging/applications/io.github.nicolasmunozc.open-console.desktop`).
- `desktop/`: the desktop admin app (Tauri 2 + Svelte page), its single-instance socket and its autostart packaging; see `desktop/README.md`.
- `AGENTS.md`: how to build, test and contribute.

## Build

```bash
cargo build --workspace
cargo run -p ocd -- --version
```

Tested on CachyOS with an NVIDIA RTX 4060.

To update an existing install of this version, in order: install the new `ocd`
binary, run `systemctl --user restart ocd.service`, install the app (close any
running app window first) and install the menu entry. Full steps and rollback
are in `docs/FIRST-RUN.md` step g.

## `ocd` commands

Configuration lives in `$XDG_CONFIG_HOME/open-console/config.toml` (default `~/.config/open-console/config.toml`); see `docs/CONFIG.md` for the format, validation rules and port allocation. The daemon listens on `$XDG_RUNTIME_DIR/open-console/ocd.sock` and exposes per-console slot sockets under `$XDG_RUNTIME_DIR/open-console/consoles/<n>/ocd.sock`; see `docs/API.md` for the full API, error codes and events.

```bash
# Run the daemon (one per user; rebuilds from running consoles before serving).
ocd serve
ocd status

# Read-only check of the PC and install (works with the daemon stopped; never
# changes anything or asks for a password; exits 1 on any fail line).
# --json prints the same checks as one versioned JSON document (docs/CONFIG.md),
# including optional fixed actions the desktop app can run with a button.
ocd doctor
ocd doctor --json

# Register an existing directory in place as a profile.
ocd profile add <id> --name <name> --home <abs dir>
ocd profile list
ocd profile import-saves <profile> <source> <game> [--replace] [--from <dir>]
ocd profile saves <profile>

# Consoles get a fixed Sunshine base port, 28989 + 100*(n-1), stored at creation.
# Creation takes the lowest index whose whole port block is free on the host.
# add/remove try to open/close the console's firewall ports through the
# installed helper (pkexec); --no-firewall skips that step.
ocd console add [--name <name>] [--no-firewall]
ocd console list
ocd console remove <n> [--no-firewall]
ocd console firewall <n> open|close|status

# Lifecycle and session commands over the admin socket (exit 1 if no daemon runs).
ocd console start <n>
ocd console stop <n>
ocd console recheck <n>
ocd session pick <n> <profile>
ocd session release <n>
ocd session launch <n> <source> <id>
ocd games
```

### Doctor

`ocd doctor` is a read-only diagnosis of the PC and the install, safe to run at any time (including with the daemon stopped): it never changes anything, never asks for a password, never starts Steam or a console and never touches a running console. It prints one tab-separated line per check, `<ok|warn|fail|skip>\t<check>\t<found>[\t<fix or check>]`, with stable check names, and exits `0` when there is no `fail` (warnings allowed) or `1` with one `ocd: ...` stderr line otherwise. It checks config and profiles, library path, console image contract (telling a missing image from missing/broken/hung Podman), NVIDIA driver vs the effective CDI spec and 32-bit libraries (a real missing pacman package vs other pacman failures, and pacman-listed but missing files reported by name), CDI specs (JSON or YAML via serde into `serde_json::Value`, host paths only, precedence and same-directory conflicts for `nvidia.com/gpu=all`, invalid/unreadable/non-CDI other files as warnings when a valid spec remains, other vendors ignored), host groups/subgid (the user is resolved once per run), real read/write access to `/dev/uhid` (with login/reboot advice when the shipped rule is already installed), the udev rule, firewall helper/policy and readable port state with a bounded timeout, discovery (Avahi/LAN), NVENC library presence (the line reports the library is present for the loaded driver and that real encoding is not tested by doctor), disk space and the user service (including system unit directories, XDG fallback and reporting an unreachable user bus as cannot check). Output fields are sanitized to one line with tab-separated fields, broken stdout pipes do not panic, and each `fail`, `warn` and `skip` line carries the fix or the command to check it. `ocd doctor --json` exists and prints the same checks in the same order as one versioned JSON document (`{"version": 1, "checks": [...]}` with `id`, `status`, `found`, `fix` and `commands`); the desktop app's doctor button uses it. Each non-ok check may also carry an additive optional `action` object beside `commands` (for example `{"id":"firewall_check","consoles":[1,2]}` or `{"id":"cdi_generate_etc_yaml"}`): the app maps its `id` to a fixed Rust allowlist and runs only those fixed operations (firewall check/open through the installed `oc-firewall` with `pkexec`, starting or enabling the `ocd` user service without root, and fixed root fixes such as `modprobe`, enabling Avahi and regenerating the CDI file) with absolute program paths, no shell, validated console numbers and CDI output paths chosen by the shell from a closed list of literal names; the check is repeated afterwards. Fixes that install files or packages keep their command and have no button, and the service/daemon buttons only appear when the user unit is installed. `ocd doctor` itself stays read-only and never asks for a password. See `docs/CONFIG.md` for the exact output, action contract and debug overrides.

### Firewall helper

The host firewall is managed by the small `oc-firewall` helper installed once with its polkit policy (commands in `crates/oc-firewall/README.md`, step d in `docs/FIRST-RUN.md`). `ocd` and the daemon stay unprivileged: only the user's CLI runs the helper through `pkexec`, with fixed absolute paths, exact argv and the inherited terminal for the polkit prompt. `ocd console add` opens the new console's ports after creating it and `ocd console remove <n>` closes them after removing it (both accept `--no-firewall`); any helper or password failure leaves the console operation's stdout and exit code untouched and prints one stderr message with the reason and the exact retry command. When the helper is not installed there is no prompt, only the install commands. Existing consoles created earlier are opened with `ocd console firewall <n> open`. `ocd console firewall <n> status` tries the helper unprivileged first and asks `pkexec` for the authoritative answer when it reports needing root; `close` and `status` also accept a console number that no longer exists. Rules added by hand with the `open-console console <n>` comment tag are recognised. The firewall is never exposed through the slot API.

### Saves per profile

Every profile owns its Proton prefixes (`<data dir>/profiles/<id>/lib-upper/compatdata/<appid>`) and shader cache (`<data dir>/profiles/<id>/lib-upper/shadercache`), marked by `<data dir>/profiles/<id>/.steamapps-v2`; it never sees the PC's `compatdata` or `shadercache`. A non-empty `lib-upper` or non-empty old `<id>/compatdata`/`<id>/shadercache` without that marker is a legacy layer and is refused (`legacy_profile_layer`) without writing anything, matching the image. `ocd profile import-saves <profile> <source> <game> [--replace]` copies the PC's Proton prefix for one Steam game into the profile on request, through the running daemon (`POST /profiles/{id}/import-saves`). For a local game it resolves the PC prefix itself (the game folder's Steam prefix or each matching Steam non-Steam shortcut's prefix using its stored `AppId`, read-only, real directory with real `pfx`), refuses to guess when more than one candidate exists, and lets the person choose by last modified date and size; an explicit `--from <dir>` still works. It refuses while the profile is held by a console or another operation, while the game is running on the PC with that prefix (checked by canonical path/dev-inode, so symlink or `//` aliases match, and rechecked immediately before the swap), when the PC has no data, or when the profile already has data unless `--replace` moves the old prefix aside to a timestamped sibling (never deleted). Replace syncs the copied tree before the swap, writes and syncs a marker with the old and staged-new inodes (inodes survive a reboot; device numbers such as btrfs anonymous devices are not trusted) before the exchange and directory-syncs each rename, so old data is never the only unsynced copy; if a crash leaves a missing, empty, truncated or invalid marker with an ambiguous `.oc-import-<appid>-...` sibling, that sibling is preserved as `<appid>.old-<timestamp>` instead of deleted, as is any temp not positively proven to be the recorded staged new copy (including previous-format markers), while a provably unfinished new copy (`-new-` temp that is never exchanged) is cleaned. The copy is built in a hidden per-profile temp outside the slot-visible `lib-upper` and installed, removed and backed up with directory descriptors using `O_NOFOLLOW` below the profile root, is verified for free space after cleaning stale temps, uses reflinks where available, preserves modes and mtimes, copies symlinks as symlinks without following them, and skips sockets/FIFOs/devices with a warning; an interrupted copy leaves the old state untouched. The CLI prints that it is working and waits without a timeout; disconnecting or killing the CLI does not cancel the daemon's copy. `ocd profile saves <profile>` lists installed games and profile data with sizes and whether the PC has data to import.

This copies **Proton prefixes only**. Native Linux games keep their saves in the profile HOME, which is not copied for individual games, and Steam Cloud games may sync their saves by themselves.

Windows non-Steam games installed inside a Steam prefix (`steamapps/compatdata/<id>/pfx/drive_c/...`) are detected as pending local games without touching the library; `Program Files (x86)/Steam` and `openxr` are refused as system folders. The first time a profile opens or tests one, `ocd` seeds that profile's own prefix from the PC's on the host in a hidden temp under the profile directory (registry and installed runtimes; no game folder, no `drive_c/users` personal data and no prefix Steam client folders), links the game folder to `/games/<id>` inside the slot, checks free space after cleaning stale temps, refuses while the PC is using that prefix and keeps one cancellable seed per profile and game. Personal data can still arrive through `ProgramData`, the registry files and saves inside the shared read-only game folder. Explicit `import-saves` copies the prefix including saves, still skipping the game folder and Steam client folders. Games depending on another launcher such as Ubisoft Connect may need their own login per profile or may not run. See `docs/adr/0008-prefix-installed-games.md`.

With a daemon running it is the only writer of `config.toml`: config-changing CLI commands (`profile add`, `console add`, `console remove`) send the change to the daemon, which validates it, writes atomically and applies it under one lock, and reports a refusal; without a daemon they behave exactly as before. `XDG_RUNTIME_DIR` must be owned by the user with mode `0700`. A profile in use elsewhere is shown in the slot API as `en uso en <console display name>` so the launcher can lock it (for example `en uso en TV comedor`).

Results go to stdout and errors to stderr prefixed with `ocd: `. Exit codes: `0` success, `2` usage error, `1` any other failure.

## License

GPL-3.0-only. See `LICENSE`.
