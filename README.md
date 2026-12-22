# Open Console

Turn a Linux gaming PC into a console for the whole house. Each TV, phone or handheld gets its own isolated session, streamed with [Sunshine](https://github.com/LizardByte/Sunshine) to an unmodified [Moonlight](https://moonlight-stream.org/) client; each player picks a profile with their own accounts and saves; the games are installed once and shared. The desktop keeps working while sessions run.

**Status: early development.** Phase 0 (spikes) is done: rootless Podman slots with headless labwc, Sunshine and NVENC; two Steam accounts playing at once; per-slot audio and gamepads. Phase 1 (one remote session with the `ocd` daemon and a console launcher) is in progress. Nothing here is ready to install.

## Documents

- `plan.md`: vision, requirements, architecture and roadmap (Spanish).
- `docs/spikes/`: phase-0 evidence; `docs/adr/`: decisions.
- `docs/API.md`: the `ocd` local API (HTTP/1.1 + WebSocket over Unix sockets, exact schemas, error codes and events).
- `docs/CONFIG.md`: `ocd` configuration format and port allocation.
- `docs/FIRST-RUN.md`: first real run on the PC (host setup, install, firewall, Moonlight, launch); installs `packaging/systemd/ocd.service`, the systemd user unit for `ocd serve`.
- `AGENTS.md`: how to build, test and contribute.

## Build

```bash
cargo build --workspace
cargo run -p ocd -- --version
```

Tested on CachyOS with an NVIDIA RTX 4060.

## `ocd` commands

Configuration lives in `$XDG_CONFIG_HOME/open-console/config.toml` (default `~/.config/open-console/config.toml`); see `docs/CONFIG.md` for the format, validation rules and port allocation. The daemon listens on `$XDG_RUNTIME_DIR/open-console/ocd.sock` and exposes per-console slot sockets under `$XDG_RUNTIME_DIR/open-console/consoles/<n>/ocd.sock`; see `docs/API.md` for the full API, error codes and events.

```bash
# Run the daemon (one per user; rebuilds from running consoles before serving).
ocd serve
ocd status

# Register an existing directory in place as a profile.
ocd profile add <id> --name <name> --home <abs dir>
ocd profile list

# Consoles get a fixed Sunshine base port, 28989 + 100*(n-1), stored at creation.
# Creation takes the lowest index whose whole port block is free on the host.
ocd console add [--name <name>]
ocd console list
ocd console remove <n>

# Lifecycle and session commands over the admin socket (exit 1 if no daemon runs).
ocd console start <n>
ocd console stop <n>
ocd console recheck <n>
ocd session pick <n> <profile>
ocd session release <n>
ocd session launch <n> <source> <id>
ocd games
```

With a daemon running it is the only writer of `config.toml`: config-changing CLI commands (`profile add`, `console add`, `console remove`) send the change to the daemon, which validates it, writes atomically and applies it under one lock, and reports a refusal; without a daemon they behave exactly as before. `XDG_RUNTIME_DIR` must be owned by the user with mode `0700`. A profile in use elsewhere is shown in the slot API as `en uso en <console display name>` so the launcher can lock it (for example `en uso en TV comedor`).

Results go to stdout and errors to stderr prefixed with `ocd: `. Exit codes: `0` success, `2` usage error, `1` any other failure.

## License

GPL-3.0-only. See `LICENSE`.
