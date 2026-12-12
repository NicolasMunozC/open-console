# ADR 0001: Rootless Podman as the slot container runtime

Date: 2026-12-12 · Status: accepted · Evidence: `docs/spikes/01`–`04`, `odd/tasks/phase-0-spikes.md`

## Context

Each console slot (one per device) is an isolated sandbox: its own compositor, Steam, Sunshine, private audio and private input, sharing only the GPU, CPU and a read-only game library. `plan.md` recommended rootless Podman, pending phase 0. Docker (rootful) was the alternative; Polaris uses it.

## Decision

Slots run as **rootless Podman** containers, started by the user's systemd services. The daemon talks to the runtime through an internal interface so another runtime can be added later; Docker is not supported for now.

## Evidence from phase 0 (RTX 4060, CachyOS, Hyprland)

| Need | Result rootless | Spike |
| --- | --- | --- |
| Headless compositor + capture + NVENC | labwc headless, Sunshine `capture=wlr`, h264/hevc/av1_nvenc via CDI | 01 |
| Real client | Moonlight Android, HEVC 1080p ~15 Mbps, "Se ve fluido" | 04 |
| Two Steam accounts, two games at once | LEGO Worlds (Proton) + Valheim (native), shared library read-only overlay, real library unchanged | 02 |
| 32-bit NVIDIA userspace | not in CDI; host `lib32-nvidia-utils` files bind-mounted read-only (always driver-matched) | 02 |
| Network per slot | `--network=pasta` with published ports; avoids sharing the slot's X11 abstract socket with the host | 02 |
| Private audio | per-slot PipeWire; host PipeWire unchanged | 03 |
| Private input | uhid pads tagged per slot + in-container broker; keyboard/mouse via XTest; two devices verified independent | 03 |

## Costs and constraints accepted

- **Host udev rule (root) is required** for input isolation: virtual devices are created by the kernel in the host `/dev/input` whatever the runtime. The installer must ship `72-open-console-slot-input.rules` and per-slot system groups (one-time `sudo`). Docker would not remove this need.
- **File capabilities** must be stripped in images (`setcap -r` on labwc, sunshine); cost: no `CAP_SYS_NICE` priority for Sunshine's EGL context (no visible impact in the test).
- **Packaging drift**: Arch moved to OpenSSL 4 while Sunshine links OpenSSL 3 (`openssl-3` package needed); the image must pin and check libraries (`ldd` guard).
- **gamescope nested in labwc** did not work with Steam's UI (CEF tab-kill loop); Steam runs on labwc's Xwayland. Revisit separately; not a runtime issue.

## Why not Docker (rootful)

- Its daemon runs as root and the `docker` group is root-equivalent, against "el escritorio es sagrado".
- Its main advantage, easier device passthrough as root, did not matter: the hard part (keeping virtual devices away from the desktop) is solved by udev on the host in both cases.
- Rootless Podman integrates with user systemd services, which fits "starts with the PC".

## Consequences for the design (outside this ADR)

- One **library owner** updates games; sandboxes must never update (each sandbox's Steam self-updated and copied whole games into its layer: 18 GB in 15 min in T2, 4.3 GB again in T3).
- **Account sign-in** is a one-time desktop-app action (sandbox shown as a window on the PC), then remote sessions start logged in.
