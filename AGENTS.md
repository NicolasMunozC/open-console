# Agents guide

Rules for any agent (human or AI) working in this repository. The product vision and roadmap are in `plan.md` (Spanish); the current phase's specs and tasks are in `odd/tasks/`.

## Layout

| Path | What |
| --- | --- |
| `crates/ocd/` | The daemon (`ocd`), Rust |
| `docs/adr/` | Architecture decisions; add one per new decision |
| `docs/spikes/` | Spike reports (evidence, not product code) |
| `docs/API.md` | Contract of the `ocd` local API |
| `spikes/` | Throwaway spike scripts and images; never product code |
| `odd/tasks/` | Task documents: specs (quoted verbatim), tasks, log |

## Build and check

Run before every commit that touches Rust:

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Tests check behaviour through the public interface (CLI, API), asserting exit code, stdout and stderr.

`crates/ocd/tests/desktop_contract.rs` drives the real `ocd serve` with the desktop app's real admin client, protecting the page/daemon admin contract, its fields, refusals, events and edit semantics.

New tests must spawn `ocd` only through the shared temp-environment constructor in `crates/ocd/tests/common/mod.rs` and must not depend on paths or ports used by a real daemon or console.

## Rules

- **The desktop is sacred.** No session may take the desktop's screen, audio or input.
- **Never modify the real Steam library** (`~/.local/share/Steam/steamapps`). It may only be a read-only OverlayFS lower layer.
- **Never run `steam` on the host**, not even `steam --version`: it starts the client.
- **Root or host-wide changes** (sudo, udev rules, firewall) are proposed to the human, never applied by an agent.
- **The repository is public.** Never commit SteamIDs, LAN IPs, pairing PINs or ids, device names, credentials or anything under `spikes/.state/`.
- **Disk space is limited.** Check `df -h /home` before building images or copying game data; remove dangling images you create.
- GPU and real-device tests (Moonlight, gamepads, games) are run by Nicolas on his PC; prepare exact steps instead of claiming results.
- Code, comments, commits and docs in English; `plan.md` stays in Spanish.
- Commits follow Conventional Commits.
- **After each commit, push the branch to the remote** (standing owner instruction, 2026-12-31), after checking the diff has no private data.
- **The desktop app never tells the person to run a command it can run itself**; anything that needs root goes through `pkexec` with fixed arguments.
