# Open Console

Turn a Linux gaming PC into a console for the whole house. Each TV, phone or handheld gets its own isolated session, streamed with [Sunshine](https://github.com/LizardByte/Sunshine) to an unmodified [Moonlight](https://moonlight-stream.org/) client; each player picks a profile with their own accounts and saves; the games are installed once and shared. The desktop keeps working while sessions run.

**Status: early development.** Phase 0 (spikes) is done: rootless Podman slots with headless labwc, Sunshine and NVENC; two Steam accounts playing at once; per-slot audio and gamepads. Phase 1 (one remote session with the `ocd` daemon and a console launcher) is in progress. Nothing here is ready to install.

## Documents

- `plan.md`: vision, requirements, architecture and roadmap (Spanish).
- `docs/spikes/`: phase-0 evidence; `docs/adr/`: decisions.
- `docs/API.md`: the `ocd` local API (draft).
- `AGENTS.md`: how to build, test and contribute.

## Build

```bash
cargo build --workspace
cargo run -p ocd -- --version
```

Tested on CachyOS with an NVIDIA RTX 4060.

## License

GPL-3.0-only. See `LICENSE`.
