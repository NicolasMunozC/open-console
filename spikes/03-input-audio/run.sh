#!/usr/bin/env bash
# Spike T3: the T2 Steam slots plus audio supervision and Moonlight input.
# Same HOMEs and the same read-only library overlay as T2 (spikes/.state).
#
# Usage: ./run.sh build | up a|b|p|q | down a|b|p|q | logs a|b|p|q | status
#        ./run.sh login a|b           one-time Steam sign-in in a window on this desktop
#        ./run.sh shot a|b|p|q | launch a|b <appid> | type a|b <text> | key a|b <key>...
#        ./run.sh audio a|b|p|q       private PipeWire state of the slot
#        ./run.sh vinput a|b|p|q      GET /api/virtual-input/status
#        ./run.sh audit               host view: virtual input devices, seats, Hyprland, host audio nodes
#        ./run.sh probe <mode> <name> [probe args]   one throwaway virtual device (see probe/)
#        ./run.sh client-build | client p <pin> | client-stream p | client-down
#
# Slots p and q are probe slots (own HOMEs in spikes/.state/input-probe[-q], no Steam,
# no library) used for machine-only input/audio tests without touching the
# paired HOMEs of a and b.
#
# Input (env, default INPUT=uhid):
#   INPUT=none    no kernel input path (T2 behaviour; keyboard/mouse via XTest only)
#   INPUT=uhid    --device /dev/uhid: gamepads as kernel HID devices; keyboard/mouse via XTest
#   INPUT=all     --device /dev/uhid --device /dev/uinput: everything as kernel devices
#   DEVTAG=1      preload oc-devtag.so so every device phys ends in "@<container name>"
#   BROKER=1      bind only this slot's tagged event/hidraw nodes into the slot's /dev
#   SLOT_GAMEPAD  Sunshine gamepad type (default xone: no touchpad, uhid, kernel keeps the name)
set -euo pipefail
cd "$(dirname "$0")"

IMAGE=localhost/open-console-input:spike
CLIENT_IMAGE=localhost/open-console-moonlight-probe:spike
STATE="$(cd .. && pwd)/.state"
CLIENT_ENV="-e XDG_RUNTIME_DIR=/tmp/xdg-client -e WAYLAND_DISPLAY=wayland-0 -e QT_QPA_PLATFORM=wayland -e HOME=/home/player"
# The real library: only ever used as the read-only overlay lower layer.
REAL_STEAMAPPS="${REAL_STEAMAPPS:-$HOME/.local/share/Steam/steamapps}"

slot() {
    case "${1:-}" in
        a) NAME=oc-steam-a; PORT=48989; DIR="$STATE/steam-a"; PROBE=0; SGID=2001 ;;
        b) NAME=oc-steam-b; PORT=49089; DIR="$STATE/steam-b"; PROBE=0; SGID=2002 ;;
        p) NAME=oc-probe-p; PORT=49189; DIR="$STATE/input-probe"; PROBE=1; SGID=2003 ;;
        q) NAME=oc-probe-q; PORT=49289; DIR="$STATE/input-probe-q"; PROBE=1; SGID=2004 ;;
        *) echo "slot must be a, b, p or q" >&2; exit 2 ;;
    esac
}

# Sunshine port layout relative to the base port (see docs/spikes/01).
publish_args() {
    local p=$1
    for o in -5 0 1 21; do printf -- '-p %d:%d/tcp ' $((p + o)) $((p + o)); done
    for o in 9 10 11 13; do printf -- '-p %d:%d/udp ' $((p + o)) $((p + o)); done
}

# CDI injects only 64-bit NVIDIA userspace; Steam and Proton need the 32-bit
# libs too. Bind the host's own (driver-matched) files read-only.
lib32_args() {
    pacman -Qlq lib32-nvidia-utils 2>/dev/null | while read -r f; do
        case "$f" in /usr/lib32/*/ | */) continue ;; /usr/lib32/*) ;; *) continue ;; esac
        [ -e "$f" ] && printf -- '-v %s:%s:ro ' "$f" "$f"
    done
}

input_args() {
    case "${INPUT:-uhid}" in
        none) ;;
        uhid) printf -- '--device /dev/uhid ' ;;
        all) printf -- '--device /dev/uhid --device /dev/uinput ' ;;
        *) echo "INPUT must be none, uhid or all" >&2; exit 2 ;;
    esac
    if [ "${DEVTAG:-1}" = 1 ]; then
        printf -- '-e SUNSHINE_PRELOAD=/usr/local/lib/oc-devtag.so -e OC_SLOT_TAG=%s -e OC_DEVTAG_DEBUG=1 ' "$NAME"
    fi
    # Broker: exposes only this slot's tagged devices inside the slot (see input-broker.sh).
    if [ "${BROKER:-1}" = 1 ] && [ "${INPUT:-uhid}" != none ] && [ "${DEVTAG:-1}" = 1 ]; then
        printf -- '--cap-add SYS_ADMIN -v /dev:/run/oc-host-dev:ro -e OC_BROKER=1 '
    fi
    # Per-slot supplementary group: container gid SGID maps to host subgid
    # 99999+SGID with keep-id and subgid 100000:65536 (observed 2001 -> 102000,
    # 2003 -> 102002), the group the host udev rule gives this slot's devices to.
    printf -- '-e OC_SLOT_GID=%s ' "$SGID"
}

# Exec as the player (the container starts as root only for ldconfig).
pexec() {
    podman exec -u 1000 -e HOME=/home/player -e XDG_RUNTIME_DIR=/tmp/xdg-player \
        -e WAYLAND_DISPLAY=wayland-0 "$@"
}

webui() { # webui <path> [curl args]: Sunshine web UI of the slot ($PORT+1)
    local cred=slot:slot path=$1; shift
    curl -sk -u "$cred" "$@" "https://127.0.0.1:$((PORT + 1))$path"
}

case "${1:-}" in
    build) podman build -t "$IMAGE" . ;;
    up)
        slot "${2:-}"
        env_args=(-e SLOT_GAMEPAD="${SLOT_GAMEPAD:-xone}")
        for v in GAMESCOPE GAMESCOPE_ARGS STEAM_ARGS STEAM SUNSHINE_LOG_LEVEL; do
            [ -n "${!v:-}" ] && env_args+=(-e "$v=${!v}")
        done
        if [ "$PROBE" = 1 ]; then
            mkdir -p "$DIR/home"
            lib_args=(); env_args+=(-e STEAM=0)
        else
            mkdir -p "$DIR/home" "$DIR/library/steamapps" "$DIR/upper" "$DIR/work"
            lib_args=(-v "$DIR/library:/library"
                -v "$REAL_STEAMAPPS:/library/steamapps:O,upperdir=$DIR/upper,workdir=$DIR/work")
        fi
        # shellcheck disable=SC2046
        podman run -d --rm --name "$NAME" --hostname "$NAME" \
            --userns=keep-id --user 0 --security-opt no-new-privileges \
            --device nvidia.com/gpu=all \
            $(input_args) \
            --network=pasta $(publish_args "$PORT") \
            --shm-size=1g --ulimit host \
            -e SLOT_PORT="$PORT" -e SLOT_NAME="$NAME" \
            "${env_args[@]}" \
            -v "$DIR/home:/home/player" \
            "${lib_args[@]}" \
            $(lib32_args) \
            "$IMAGE"
        ;;
    login)
        slot "${2:-}"; [ "$PROBE" = 0 ] || { echo "login is for a or b" >&2; exit 2; }
        host_sock="${XDG_RUNTIME_DIR:?}/${WAYLAND_DISPLAY:?}"
        [ -S "$host_sock" ] || { echo "no host wayland socket at $host_sock" >&2; exit 1; }
        podman container exists "$NAME" && podman stop -t 10 "$NAME" >/dev/null
        mkdir -p "$DIR/home" "$DIR/library/steamapps" "$DIR/upper" "$DIR/work"
        # Same HOME and library overlay as the slot; no published ports, no input devices.
        # shellcheck disable=SC2046
        podman run -d --rm --name "$NAME-login" --hostname "$NAME" \
            --userns=keep-id --user 0 --security-opt no-new-privileges \
            --device nvidia.com/gpu=all \
            --network=pasta \
            --shm-size=1g --ulimit host \
            -e LOGIN_MODE=1 -e HOST_WAYLAND=/tmp/host-wayland/socket \
            -v "$host_sock:/tmp/host-wayland/socket" \
            -v "$DIR/home:/home/player" \
            -v "$DIR/library:/library" \
            -v "$REAL_STEAMAPPS:/library/steamapps:O,upperdir=$DIR/upper,workdir=$DIR/work" \
            $(lib32_args) \
            "$IMAGE"
        echo "Sign in in the window, then: ./run.sh down-login ${2} && ./run.sh up ${2}"
        ;;
    down-login) slot "${2:-}"; podman stop -t 10 "$NAME-login" ;;
    down)
        slot "${2:-}"; podman stop -t 10 "$NAME"
        # --rm removal is asynchronous; wait so an immediate `up` can reuse the name.
        for _ in $(seq 20); do podman container exists "$NAME" || break; sleep 0.5; done
        ;;
    logs) slot "${2:-}"; podman logs -f "$NAME" ;;
    status)
        podman ps -a --filter name=oc- --format '{{.Names}}\t{{.Status}}\t{{.Ports}}'
        for s in a b p q; do
            slot "$s"
            podman container exists "$NAME" || continue
            echo "== $NAME"
            podman exec "$NAME" pgrep -a -f 'steamwebhelper -no|steamrt64/steam |sunshine|labwc|wireplumber|pipewire' \
                | cut -c1-160 || true
        done
        ;;
    audio)
        slot "${2:-}"
        pexec "$NAME" sh -c 'pgrep -a -f "pipewire|wireplumber"; echo "--- pactl"; pactl info | grep -E "Server Name|Default Sink|Default Source";
            pactl list short sinks; pactl list short sources; echo "--- pw-cli nodes";
            pw-cli ls Node | grep -E "node.name|media.class"'
        ;;
    vinput) slot "${2:-}"; webui /api/virtual-input/status; echo ;;
    audit)
        echo "== host virtual input devices (name | phys | node | ID_SEAT | LIBINPUT_IGNORE_DEVICE)"
        for d in /sys/class/input/input*; do
            n=$(cat "$d/name" 2>/dev/null); ph=$(cat "$d/phys" 2>/dev/null)
            case "$d" in */devices/virtual/*) ;; esac
            real=$(readlink -f "$d")
            case "$real" in */virtual/*|*uhid*) ;; *) continue ;; esac
            for ev in "$d"/event*; do
                [ -e "$ev" ] || continue
                node=/dev/input/$(basename "$ev")
                props=$(udevadm info -q property -n "$node" 2>/dev/null)
                seat=$(sed -n 's/^ID_SEAT=//p' <<<"$props"); ign=$(sed -n 's/^LIBINPUT_IGNORE_DEVICE=//p' <<<"$props")
                printf '%s | %s | %s %s | %s | %s\n' "$n" "$ph" "$node" "$(stat -c '%U:%G %a' "$node")" "${seat:-seat0(default)}" "${ign:--}"
            done
        done
        echo "== hyprctl devices (keyboards, mice, touch, tablets)"
        hyprctl devices -j | python3 -c 'import json,sys
d=json.load(sys.stdin)
for k,v in d.items():
    if isinstance(v,list):
        for x in v: print(k, "|", x.get("name"))'
        echo "== host PipeWire nodes"
        pw-cli ls Node 2>/dev/null | grep -c 'node.name' | sed 's/^/node count: /'
        pw-cli ls Node 2>/dev/null | grep -i -E 'node.name = ".*(sunshine|oc-|steam-a|steam-b|probe)' || echo "no sunshine/slot nodes on the host"
        echo "== host Steam"
        pgrep -a -x steam || echo "no host steam process"
        ;;
    probe)
        shift
        podman run --rm --name "oc-input-probe-$$" --network=none \
            --userns=keep-id --user 1000 --security-opt no-new-privileges \
            --device /dev/uinput --device /dev/uhid \
            --entrypoint /usr/local/bin/oc-input-probe "$IMAGE" "$@"
        ;;
    client-build) podman build -t "$CLIENT_IMAGE" -f client/Containerfile client ;;
    client-up|client)
        # A throwaway Moonlight client (moonlight-qt in its own headless
        # labwc). Runs in the slot's network namespace, so it reaches
        # Sunshine on 127.0.0.1 and nothing listens on the host.
        # `client p <pin>` also pairs it (first time only).
        slot "${2:-}"; pin="${3:-1234}"
        mkdir -p "$STATE/moonlight-probe"
        podman run -d --rm --name oc-moonlight-probe \
            --userns=keep-id --user 1000 --network "container:$NAME" \
            --device nvidia.com/gpu=all \
            -v "$STATE/moonlight-probe:/home/player" -e HOME=/home/player \
            ${CLIENT_PAD:+--device "$CLIENT_PAD" -e SDL_JOYSTICK_DISABLE_UDEV=1} \
            "$CLIENT_IMAGE" >/dev/null
        sleep 4
        [ "$1" = client ] || exit 0
        podman exec -d $CLIENT_ENV oc-moonlight-probe sh -c "moonlight pair 127.0.0.1:$PORT --pin $pin >>/home/player/client.log 2>&1"
        # Sunshine wants the pending pairing id with the PIN (GET then POST /api/pin).
        for _ in $(seq 30); do
            sleep 1
            id=$(webui /api/pin | grep -o '"id":"[0-9a-f]\{32\}"' | head -1 | cut -d'"' -f4)
            [ -n "$id" ] || continue
            webui /api/pin -X POST -H 'Content-Type: application/json' \
                -d "{\"pin\":\"$pin\",\"name\":\"moonlight-probe\",\"pairing_id\":\"$id\"}"
            echo; break
        done
        ;;
    client-stream)
        slot "${2:-}"
        podman exec -d $CLIENT_ENV oc-moonlight-probe sh -c "moonlight stream 127.0.0.1:$PORT 'Open Console' --resolution 1280x720 --fps 30 --no-vsync >>/home/player/client.log 2>&1"
        ;;
    client-down)
        podman stop -t 5 oc-moonlight-probe
        for _ in $(seq 20); do podman container exists oc-moonlight-probe || break; sleep 0.5; done
        ;;
    shot)
        slot "${2:-}"
        pexec "$NAME" grim /home/player/slot-shot.png
        echo "$DIR/home/slot-shot.png"
        ;;
    launch)
        slot "${2:-}"; [ -n "${3:-}" ] || { echo "usage: $0 launch a|b <appid>" >&2; exit 2; }
        pexec -d "$NAME" steam "steam://rungameid/$3"
        ;;
    type)
        slot "${2:-}"; shift 2
        pexec "$NAME" wtype -- "$*"
        ;;
    key)
        slot "${2:-}"; shift 2
        args=(); for k in "$@"; do args+=(-k "$k"); done
        pexec "$NAME" wtype "${args[@]}"
        ;;
    *)
        sed -n '4,13p' "$0" >&2
        exit 2
        ;;
esac
