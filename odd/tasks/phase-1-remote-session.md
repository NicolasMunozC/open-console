# Phase 1: one remote session

First product code: a minimal `ocd` daemon starts one isolated slot; inside it a console-style launcher picks a profile and shows that profile's Steam games.
Risky mechanisms (mounting a profile into a running slot, the launcher UI inside a slot) are proven by spikes first; product code lives in a Cargo workspace at the repo root.

## Specs

- S1 (plan.md, Roadmap phase 1, deliverables): "`ocd` mínimo que levanta un slot aislado; launcher con selector de perfil dentro de la sesión; resolver los «Pendientes de diseño para la fase 1»"
- S2 (plan.md, Roadmap phase 1, exit): "Desde Moonlight en la TV (PC → «Open Console») se abre el launcher, se elige perfil, se juega una hora sin cortes y el escritorio no se entera"
- S3 (plan.md, Modelo de sesión): "Primero existe la sesión aislada de un cliente (video, audio y mandos); después el jugador elige perfil y el daemon arma dentro de esa misma sesión el sandbox del perfil (cuentas, partidas, Steam). Así elegir perfil no obliga a reconectar a otro puerto."
- S4 (user, L2): after picking the profile the launcher opens "Grilla propia con los juegos de Steam" (our own game grid, not Steam Big Picture).
- S5 (user, L2): library owner = "El primer perfil (cuenta)"; with L27: "La biblioteca es del primer slot porque seria el primero que crea la cuenta y todo." Only the owner profile updates games; other profiles never update the shared library.
- S6 (user, L2): "Sí, reutilizar A y B" — the two Steam accounts signed in during phase 0 (`spikes/.state/steam-a|b/home`) become the first two profiles; A was created first, so A is the library owner.
- S7 (plan.md, R14 + Un perfil, una sesión a la vez): "Un perfil no puede estar activo en dos sesiones al mismo tiempo (remotas o local). Si ya está en uso, el launcher lo muestra como «en uso en TV comedor» y no deja elegirlo."
- S8 (plan.md, Principios, carried from phase 0 S6): "El escritorio es sagrado. Ninguna sesión toma la pantalla, el audio ni la entrada del escritorio"; the real Steam library `~/.local/share/Steam/steamapps` is never modified (read-only overlay lower layer).
- S9 (plan.md, Stack): daemon "Rust + tokio, servicio systemd de usuario"; API "JSON sobre socket Unix + WebSocket para eventos"; console UI "Tauri 2 + Svelte o React, navegación por mando (Gamepad API)"; config "TOML en `~/.config/open-console/`, estado en SQLite"; contract documented in `docs/API.md`.
- S10 (user, L24/L27, deferred): per-slot Sunshine web UI credentials are configured by the desktop app when a slot is created; login mode and its restricted Wayland socket are designed with the desktop UI; hostile-slot untagged/forged uhid is an accepted risk for home use. Not in phase 1 scope beyond not making them worse.

## Tasks

| ID | Specs | Route | Human needed | Risk | Status | Commit |
| --- | --- | --- | --- | --- | --- | --- |
| T1 | S3, S8 | worker (spike) | none | item 2 | done (verified) | d47dc85 |
| T2 | S4, S9 | worker (spike) | gamepad check | none | done (Moonlight + real pad pending) | 11e0ac1 |
| T3 | S5, S8 | worker (spike) + human | run Steam as profile B | item 1 | pending | |
| T4 | S1, S9 | inline | none | none | done | 61c3fbe |
| T5 | S1, S3, S6, S7, S9 | worker | none | item 2 | pending | |
| T6 | S4, S9 | worker | none | none | pending | |
| T7 | S2, S4, S7 | inline + human | Moonlight on the TV, one hour of play | none | pending | |

- T1 (spike `spikes/04-profile-mount`): in one running slot (Sunshine + labwc + PipeWire + broker), mount a profile's HOME after the session started and run that profile's processes with only that HOME visible: other profiles and the host `/dev` view never visible to player processes; X11/PipeWire/gamepads reach the profile processes; switching profile = stop profile processes, unmount, mount another, without restarting Sunshine or the stream. Decide the mechanism (e.g. per-profile child mount namespace created by the in-container root, or open_tree/move_mount into the player namespace) and write ADR 0002.
- T2 (spike `spikes/05-console-ui`): a Tauri 2 window runs fullscreen in the slot's headless labwc, is captured by Sunshine with NVENC, and reads the slot's uhid gamepads through the Gamepad API (WebKitGTK); image size and start time measured. Fallback named if WebKitGTK Gamepad does not work.
- T3 (spike): non-owner profiles never update the shared library: prove a mechanism (Steam config, read-only `steamapps/common` in the overlay, or both) where profile B launches an already-installed game without copy-up of game files, and profile A (owner) can update; record what the owner flow needs (update only when no other slot has the library mounted, L27).
- T4: Cargo workspace scaffold (`crates/ocd`), `AGENTS.md`, `README.md`, `docs/API.md` skeleton, CI-free local checks (`cargo fmt --check`, `cargo clippy -D warnings`, `cargo test`).
- T5: `ocd` core: TOML config, profiles (import A/B from `spikes/.state`), slot definition, profile reservation (one profile per session), container start/stop of one slot from the T1 mechanism, Unix-socket JSON API (slot-scoped socket mounted into the slot), Steam library parser (libraryfolders.vdf + appmanifest) for installed games; systemd user unit.
- T6: console launcher (Tauri 2) inside the slot: profile picker (in-use profiles locked, S7) → own grid of the profile's Steam games → launch; gamepad navigation; talks only to the slot-scoped `ocd` socket.
- T7: Sunshine `apps.json` entry «Open Console» opens the launcher; end-to-end from Moonlight on the TV; one-hour play test by Nicolas; desktop unaffected.

## Log

- L1 (user): "Listo continua" — start phase 1 after the phase-0 review fixes (phase-0 doc L23-L27).
- L2 (user, ask): after picking a profile → "Grilla propia con los juegos de Steam"; library owner → "El primer perfil (cuenta)"; reuse spike accounts → "Sí, reutilizar A y B".
- L3: Ordering: T1, T2 run in parallel (independent spikes, disjoint dirs, slots p and q); T3 after T1 (needs the profile mount); T4 can start any time; T5 after T1+T4; T6 after T2+T5; T7 last.
- L4: T1 done (d47dc85): mechanism (a) per-profile child mount+pid namespace from the container root ns recommended (ADR 0002 Proposed); session PIDs unchanged across switch with a Moonlight probe connected; fail-closed rc 3/4/5; library lower unchanged. Gaps: Steam not run (graceful stop, pressure-vessel), shared netns/IPC/X11/uhid. Independent read-only verify of d47dc85 still pending (item 2). User: stop after T1/T2 and continue tomorrow.
- L5: T2 done (11e0ac1): Tauri 2 runs fullscreen in headless labwc (Wayland native; Xwayland needs WEBKIT_DISABLE_DMABUF_RENDERER=1), NVENC found; WebKitGTK Gamepad API unreliable in slots (no udev hotplug, needs focus) → T6 uses Rust evdev reader with Tauri events; +304 MB image, ~500 MB RSS; slot needs an init (zombies under Sunshine PID 1); Moonlight keyboard reaches X11 only (inferred). Human steps pending: real Moonlight stream + real pad on slot q. Next session: independent verify of T1, then T3.
- L6: Independent read-only verify of T1 (d47dc85): S3 and S8 met; every T1 clause proven by recorded evidence (isolation of other profiles and host /dev, X11/PipeWire/pads reach profile, switch without session restart, fail-closed rc 3/4/5, library lower unchanged, nnp=1 capbnd=0). No blockers. Follow-ups for T5+: serialize pick/stop in ocd (no lock today: TOCTOU between assert_clean and unshare, unlocked $CTL/active); shared netns/IPC/Wayland/X11 by design (a profile X client can snoop session X input); /dev/uhid visible (S10 gap); assert_clean checks only /home/player and /library/steamapps; Steam graceful stop and pressure-vessel untested (T3/T5); login mode still mounts HOME at start (T5); stop_profile may misreport an unreaped zombie parent as alive.
