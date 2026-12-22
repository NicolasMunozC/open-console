# Open Console

Turn a Linux gaming PC into a console for the whole house. Each TV, phone or handheld gets its own isolated session, streamed with [Sunshine](https://github.com/LizardByte/Sunshine) to an unmodified [Moonlight](https://moonlight-stream.org/) client; each player picks a profile with their own accounts and saves; the games are installed once and shared. The desktop keeps working while sessions run.

**Status: early development.** Phase 0 (spikes) is done: rootless Podman slots with headless labwc, Sunshine and NVENC; two Steam accounts playing at once; per-slot audio and gamepads. Phase 1 (one remote session with the `ocd` daemon and a console launcher) is in progress. Nothing here is ready to install.

## Documents

- `plan.md`: vision, requirements, architecture and roadmap (Spanish).
- `docs/spikes/`: phase-0 evidence; `docs/adr/`: decisions.
- `docs/API.md`: the `ocd` local API (draft).
- `docs/CONFIG.md`: `ocd` configuration format and port allocation.
- `AGENTS.md`: how to build, test and contribute.

## Build

```bash
cargo build --workspace
cargo run -p ocd -- --version
```

Tested on CachyOS with an NVIDIA RTX 4060.

## `ocd` commands

Configuration lives in `$XDG_CONFIG_HOME/open-console/config.toml` (default `~/.config/open-console/config.toml`); see `docs/CONFIG.md` for the format, validation rules and port allocation.

```bash
# Register an existing directory in place as a profile; the first becomes the library owner.
ocd profile add <id> --name <name> --home <abs dir>
ocd profile list

# Consoles get a fixed Sunshine base port, 49289 + 100*(n-1), stored at creation.
# Creation takes the lowest index whose whole port block is free on the host.
ocd console add [--name <name>]
ocd console list
ocd console remove <n>
```

Results go to stdout and errors to stderr prefixed with `ocd: `. Exit codes: `0` success, `2` usage error, `1` any other failure.

## License

GPL-3.0-only. See `LICENSE`.
