# Phase 0: spikes

Validate the four risky premises of `plan.md` on Nicolas's PC before any product code.
Each spike produces a report in `docs/spikes/` and, when it decides something, an ADR in `docs/adr/`. Spike scripts live in `spikes/<n>-<name>/` and are throwaway, never product code.

## Specs

- S1 (plan.md, Roadmap phase 0): "Dos sandboxes de Steam con cuentas distintas y dos juegos a la vez"
- S2 (plan.md, Roadmap phase 0): "Podman rootless con gamescope headless + Sunshine por slot + NVENC"
- S3 (plan.md, Roadmap phase 0): "aislamiento de mandos y audio"
- S4 (plan.md, Roadmap phase 0): "acceso directo de Moonlight que entra a una app con un toque"
- S5 (plan.md, Roadmap phase 0 exit): "Los cuatro spikes documentados y decisión de runtime tomada"
- S6 (plan.md, Principios): "El escritorio es sagrado. Ninguna sesión toma la pantalla, el audio ni la entrada del escritorio" — spikes must not modify the real Steam library, the desktop's Steam login, or the desktop audio/input; the real library is mounted read-only (OverlayFS lower layer).

## Environment (observed 2026-12-12)

CachyOS rolling, Hyprland (Wayland); RTX 4060 8 GB, driver 620.85.02; 12 CPUs, 15 GB RAM.
podman 6.2.1 rootless (netavark, cgroup v2), subuid 100000:65536; docker 29.10.1 active; nvidia-container-toolkit 1.20.2 with CDI at /etc/cdi/nvidia.yaml; gamescope 3.17.0; steam 1.0.0.87; pipewire 1.6.12; /dev/uinput group input (user in input? no: user groups are sys network nopasswdlogin rfkill users video storage lp audio wheel; uinput has an ACL "+").
Missing: sunshine, moonlight, pnpm.

## Tasks

| ID | Specs | Route | Human needed | Status | Commit |
| --- | --- | --- | --- | --- | --- |
| T1 | S2, S6 | inline | none | done (core; streaming in T4) | 841d830 |
| T2 | S1, S6 | inline + human | second Steam account, interactive logins | done (library update finding) | 087d9d3 |
| T3 | S3 | inline + human | two gamepads, listening to audio | done (needs host udev rule) | f22bfe4 |
| T4 | S4 | inline + human | a Moonlight device (phone/TV) | done (stream OK; shortcut deferred by user) | b5cb20f |
| T5 | S5 | inline | none | done | ee98e7f |
| T6 | S6 | worker | none | done (hostile-slot uhid gap open) | e7ef6b8 |
| T7 | S5, S6 | worker | none | done | 33e6971 |

- T1: container image with gamescope headless + Sunshine + NVIDIA via CDI, rootless; one slot reachable on its own ports; NVENC encoding confirmed in Sunshine logs.
- T2: two Steam sandboxes (separate HOME, OverlayFS over the real library read-only) logged into two different accounts, two different games running at once.
- T3: two slots running; each gamepad and audio stream reaches only its own slot and never the desktop.
- T4: Moonlight paired to one slot; a shortcut to the "Open Console" app starts the stream in one tap; a second device cannot use that slot.
- T5: reports for T1-T4, ADR 0001 container runtime decision, plan.md updated.
- T6: harden the spike slots after the phase-0 review: no-new-privileges (podman --security-opt and setpriv --no-new-privs --bounding-set=-all), root-entrypoint fails closed if the host /dev view cannot be unmounted, oc-devtag refuses truncated tags and resets per-fd state on close, udev rule catch-all for untagged HID_PHYS @oc-* devices and current header, input-broker fixes (skip empty dev, correct rationale), run.sh subgid comment.
- T7: sync docs with the review: plan.md stale sections (compositor, network, input stack, shortcut/one tap, PIN wording), ADR 0001 costs and the input-isolation claim (cooperative Sunshine only), phase-1 design items (untagged/forged uhid, restricted Wayland socket for login mode, safe library-owner updates of the overlay lower layer, per-slot web UI credentials configured by the app when a slot is created), spike report corrections, GPL-3.0 LICENSE file.

## Log

- L1 (user, 2026-12-12, answering "¿Arrancamos?" after the four phase-0 spikes were proposed): "ok"
- L2: Environment inventory observed (see Environment). An accidental `steam --version` during the inventory started a Steam instance; it was stopped (kill -TERM of that pid) and no Steam process remained.
- L3: Repository already existed (origin github.com/NicolasMunozC/open-console); work on branch feat/phase-0-spikes; plan rewrite committed as e7537a8.
- L4: Power cut mid-session; PC rebooted. Branch, files and image survived. Someone edited the Containerfile during the cut (added `openssl` and an `ldd` missing-library guard); guard kept, package corrected to `openssl-3`.
- L5: T1 verified: rootless slot with headless labwc, Sunshine wlr capture at 1920x1080, h264/hevc/av1_nvenc found, own ports 48984/48989/48990/49010, web UI 401. Report: docs/spikes/01-slot-container.md. gamescope nesting moved to T2; WirePlumber not running (T3).
- L6: Slice boundary: e7537a8 (plan) + 841d830 (T1) form slice 1 (~526 lines).
- L7 (user): "Es que no se puede crear un acceso directo, pero eso es lo de menos. Eso lo vemos despues ,quizas si el proyecto funciona creamos nuestra propia app en un futuro."
- L8: T4 evidence: phone paired via GET/POST /api/pin with pairing_id, HEVC NVENC 1080p ~15 Mbps stream, user reports fluid. Report docs/spikes/04-moonlight-client.md.
- L9 (user): podstage images deleted on request ("Ok dale borralas"); own dangling spike images removed too. /home 95%, 24 GB free.
- L10 (user answers for T2): library at default path (~/.local/share/Steam/steamapps, read-only); "Elegí vos de los instalados"; devices: "Tengo 2 celulares disponibles con moonlight y una google tv para testear".
- L11 (parent decision): T2 games = LEGO Worlds (appid 332310, Proton) and Valheim (appid 892970, native). Slot A on port 48989 (phone 1), slot B on port 49089 (phone 2 or Google TV): one device per slot. Second account may not own these games; if so, the user picks another or uses Steam Family.
- L12: T2 preparation done (fbcad1a): oc-steam-a/b UP at Steam sign-in, pasta networking, lib32 NVIDIA bind-mounted from host, gamescope nesting failed (CEF tab killed loop) so Steam runs on labwc Xwayland; real library stat unchanged; no input in slots (T3), sign-in via QR. Awaiting human logins.
- L13 (user): "Lo que me acuerdo es que podstage lo maneja en modo que logeo aqui en pc y despues hace el remoto o algo asi" → added `run.sh login a|b` (sandbox as a window on the desktop for one-time sign-in). Both accounts signed in; headless slots then logged on alone (A <steam-account-1>, B <steam-account-2>).
- L14: S1 verified: LEGO Worlds (Proton) in A and Valheim (native) in B running at once; VRAM 1129 + 846 MiB; GPU 93 %, 3736/8188 MiB. Real library stat unchanged.
- L15: Finding: each sandbox's Steam updated the shared library by itself (Valheim update in B, SteamLinuxRuntime_4 and Project Zomboid in A); upper dirs reached 18 GB; disk 12 GB free. Both sandboxes shut down. Design input: one library owner updates; sandboxes never update.
- L16 (user): "dale continua" (after the question to delete overlay upper dirs and continue with T3). Upper/work dirs of both sandboxes deleted (homes kept); /home back to 20 GB free.
- L17 (parent): T3 scope: (1) WirePlumber running in the slot and slot audio reaching the Moonlight client, never the host desktop; (2) Moonlight gamepad/keyboard/mouse input reaching only its own slot: Sunshine virtual devices created via uinput appear host-wide in /dev/input, so the desktop (Hyprland/libinput, host Steam) and the other slot must not see or react to them; (3) with input working, Steam dialogs in a headless slot can be answered from Moonlight. Host-wide changes (udev rules in /etc, ufw) are proposed for the user to apply, never applied by the agent.
- L18 (worker, T3 partial): audio works inside the slot (pipewire/wireplumber/pipewire-pulse restart loop; Sunshine sink-sunshine-stereo; host PipeWire nodes unchanged). Keyboard/mouse: no /dev/uinput in the slot, Sunshine falls back to XTest inside the slot's X server (no host device). Gamepads: /dev/uhid + oc-devtag.so (tags phys with "@<slot>") + in-container input-broker exposing only the slot's own nodes; default pad type xone (no touchpad). Virtual devices always appear in the HOST /dev/input; full isolation needs host udev rule spikes/03-input-audio/host/72-open-console-slot-input.rules + 4 system groups (root, NOT applied). Without it, ds4/ds5 touchpads and uinput devices reach Hyprland (seen briefly 4 times during probing, removed), and host Steam could open slot pads. Host already has podstage udev rules (71-podstage-*, 99-podstage-*) that make pads owned by nicolas.
- L19 (worker): slot B's Steam again copied 4.3 GB of updates into its upper in ~1 minute (same as L15). Parent deleted it, the superseded 99-* draft rule, dangling images and the worker's /tmp scratch files; /home 18 GB free.
- L20 (user, after installing the udev rule and groups): "si ambos funcionan independientes, ambos se escuchan independientes, y ambos controles funcionan independientes". Host check: pads root:oc-slot-a/b 660, LIBINPUT_IGNORE_DEVICE=1, each slot sees only its own event node, hyprctl no virtual devices, no Sunshine nodes in host PipeWire. B upper grew 4.3 GB again (deleted).
- L21: T5: four reports in docs/spikes (01-04), ADR 0001 (rootless Podman) in docs/adr, plan.md updated (runtime decided, input risk resolved with host udev rule, library owner, login mode). Phase 0 exit criterion S5 met.
- L22: History of feat/phase-0-spikes after e7537a8 rewritten before publishing (user chose "Limpiar y publicar"): SteamIDs, LAN IPs, used PINs and pairing ids replaced by placeholders; commit ids above updated to the published ones. Published: main = feat/phase-0-spikes = 3580756.
- L23: Independent read-only review of published main 60887bb (gentle-ai-verify): privacy clean; findings 1-7 (untagged/forged uhid bypasses isolation; Sunshine web UI default creds slot/slot on LAN; missing no-new-privs and fail-open umount; login mode exposes raw Hyprland socket; oc-devtag truncation and udev catch-all gaps; overlay lower-layer updates unsupported while mounted; stale plan sections and missing LICENSE).
- L24 (user): "En cuanto al 2, creo que despues cuando creemos la app, la idea es desde ahi configurar todo eso cuando se crea un \"slot\". lo demas dale." → T6 (hardening) and T7 (docs) opened; finding 2 deferred to slot creation in the app; findings 1, 4, 6 become phase-1 design items.
- L25: T6 done (e7ef6b8): no-new-privileges + setpriv --bounding-set=-all --no-new-privs (player CapBnd 0, NoNewPrivs 1), fail-closed host /dev detach (forced umount failure → exit 1), oc-devtag refuses truncated tags and resets fd state, udev HID_PHYS catch-all (installed copy must be replaced with sudo), broker skips empty dev. Remaining gap: untagged/forged uhid from a hostile slot (phase 1). T7 done (33e6971).
- L26: Independent verify of e7ef6b8: 7/7 pass, no blockers; oc-devtag builds with -Werror and passes ASan/UBSan boundary checks. User installed the T6 rule (cmp identical). Open human check: Steam/game under the new bounding-set drop (verify ran STEAM=0).
- L27 (user): "1La biblioteca es del primer slot porque seria el primero que crea la cuenta y todo. 2Los mandos si se crean en el slot, no se debe tener acceso a el o desde el a otro slot. (ya lo hace, los controles no chocaban entre slots) 3No se a que te refieres, pero los login y todo eso se haran despues en el UI ahi se configurara todo." → Decisions: (1) library owner = the first slot/profile; it updates only when no other slot has the library mounted (or others restart after). (2) Gamepads stay created in the slot; cross-slot isolation verified; hostile-slot untagged/forged uhid reaching the desktop is an accepted risk for home use, to revisit before publishing for others. (3) Login mode and its restricted Wayland socket are designed together with the desktop UI.
