# Spike 01: one console slot in a rootless container

Date: 2026-12-12 · Task: `odd/tasks/phase-0-spikes.md` T1 (S2, S6) · Scripts: `spikes/01-slot-container/`

## Result

A rootless Podman container runs a headless wlroots compositor, a stand-in game and a Sunshine instance on its own ports, and Sunshine encodes with NVENC on the RTX 4060. No root daemon, no host display, no host audio involved.

> **Superseded for networking by spikes 02 and 03.** This T1 slot used `--network=host`. That shares the slot's X11 abstract socket with the host (spike 02, problem 5) and exposed the Sunshine web UI, with default credentials, on all host interfaces. Later slots use `--network=pasta` with only the Sunshine ports published.

Not yet proven here: a real Moonlight client streaming from the slot (T4), audio and gamepad isolation (T3), and gamescope nested inside the slot (T2, with Steam).

## Setup

- Image: Arch base, `labwc`, `wlr-randr`, `gamescope`, `vulkan-tools`, PipeWire, Sunshine `v2026.914.233613` (Arch package from the SunshineStream release), `openssl-3`.
- Run: `podman run --userns=keep-id --device nvidia.com/gpu=all --network=host -e SLOT_PORT=48989` (see `run.sh`).
- Inside: private D-Bus and PipeWire in `/tmp/xdg-player`; `labwc` with `WLR_BACKENDS=headless` running `vkcube`; Sunshine with `capture = wlr`, `encoder = nvenc`, base port 48989.

## Evidence (observed)

| Check | Observed |
| --- | --- |
| Container alive | `podman ps`: `Up 31 seconds` |
| Headless output | `wlr-randr`: `HEADLESS-1 ... 1920x1080 px (current)` |
| Capture | Sunshine: `[wayland] Found interface: zwlr_screencopy_manager_v1`, `Found monitor: Headless output 1`, `Resolution: 1920x1080` |
| NVENC via CDI | Sunshine: `Found H.264 encoder: h264_nvenc [nvenc]`, `Found HEVC encoder: hevc_nvenc [nvenc]`, `Found AV1 encoder: av1_nvenc [nvenc]` |
| Own ports | `ss`: sunshine listening on 48984, 48989, 48990, 49010 (TCP) |
| Web UI | `https://localhost:48990/` → HTTP 401 (up, credentials required) |
| Processes | `sunshine`, `pipewire`, `pipewire-pulse`, `labwc -s vkcube`, `vkcube` |

## Problems found and fixes

1. **`pacman -U <url>` fails**: it also fetches `<pkg>.sig`, which the Sunshine release does not publish (404). Fix: download with `curl`, install the local file.
2. **`labwc: Operation not permitted`** at exec: Arch ships `labwc` with `cap_sys_nice=ep` and `sunshine` with `cap_sys_admin,cap_sys_nice=p`; a rootless container cannot grant file capabilities. Fix: `setcap -r` on both. Cost: Sunshine logs `Failed to gain CAP_SYS_ADMIN` (only needed for KMS capture, unused) and `CAP_SYS_NICE capability is missing` (no high EGL context priority; watch latency in T4).
3. **`libssl.so.3: cannot open shared object file`**: Arch moved to OpenSSL 4 (`libssl.so.4`); the Sunshine package links OpenSSL 3. Fix: install `openssl-3` (coexists with 4). The build now fails if `ldd /usr/sbin/sunshine` reports a missing library.

## Open points

- **WirePlumber** is not in the process list after start (only `pipewire` and `pipewire-pulse`); its log shows only notices about the system bus. Investigate in T3 before testing audio.
- **Host network (historical, superseded)**: in T1 the slot used `--network=host` with its own base port. Spike 02 replaced it with a per-slot network namespace (`--network=pasta`) and published ports, because host networking shares the slot's X11 abstract socket with the desktop and exposes the web UI on every interface. Allocating each slot's ports is still the daemon's job.
- **Sunshine ports**: base 48989 produced 48984 (base-5), 48989, 48990 (web UI, base+1) and 49010 (base+21) on TCP; UDP video/audio ports to confirm during T4.
- **Disk**: `/home` was at 96% (23 GB free) at the start; the image is ~1-2 GB. Clean old images before T2.

## Implication for the runtime decision (ADR 0001)

Podman rootless works for the slot core (compositor, capture, NVENC). The only friction so far is file capabilities, solved by dropping them. Pending evidence: uinput/gamepads (T3) and Steam (T2).
