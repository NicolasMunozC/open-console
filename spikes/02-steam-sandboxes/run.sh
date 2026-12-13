#!/usr/bin/env bash
# Spike T2: two rootless Steam sandboxes ("slots"), each with its own HOME,
# its own Sunshine and a private overlay over the real Steam library.
#
# Usage: ./run.sh build | up a|b | down a|b | logs a|b | status
#        ./run.sh login a|b           one-time Steam sign-in in a window on this desktop
#        ./run.sh shot a|b            screenshot of the slot output (PNG in state dir)
#        ./run.sh launch a|b <appid>  ask the slot's Steam to run a game
#        ./run.sh type a|b <text>     type text into the slot (virtual keyboard)
#        ./run.sh key a|b <key>...    press keys, e.g. Return Tab Down
set -euo pipefail
cd "$(dirname "$0")"

IMAGE=localhost/open-console-steam:spike
STATE="$(cd .. && pwd)/.state"
# The real library: only ever used as the read-only overlay lower layer.
REAL_STEAMAPPS="${REAL_STEAMAPPS:-$HOME/.local/share/Steam/steamapps}"

slot() {
    case "${1:-}" in
        a) NAME=oc-steam-a; PORT=48989 ;;
        b) NAME=oc-steam-b; PORT=49089 ;;
        *) echo "slot must be a or b" >&2; exit 2 ;;
    esac
    DIR="$STATE/steam-$1"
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

# Exec as the player (the container starts as root only for ldconfig).
pexec() {
    podman exec -u 1000 -e HOME=/home/player -e XDG_RUNTIME_DIR=/tmp/xdg-player \
        -e WAYLAND_DISPLAY=wayland-0 "$@"
}

case "${1:-}" in
    build) podman build -t "$IMAGE" . ;;
    up)
        slot "${2:-}"
        mkdir -p "$DIR/home" "$DIR/library/steamapps" "$DIR/upper" "$DIR/work"
        # Optional overrides (debugging): GAMESCOPE=0, GAMESCOPE_ARGS, STEAM_ARGS.
        env_args=()
        for v in GAMESCOPE GAMESCOPE_ARGS STEAM_ARGS; do
            [ -n "${!v:-}" ] && env_args+=(-e "$v=${!v}")
        done
        # shellcheck disable=SC2046
        podman run -d --rm --name "$NAME" --hostname "$NAME" \
            --userns=keep-id --user 0 --security-opt no-new-privileges \
            --device nvidia.com/gpu=all \
            --network=pasta $(publish_args "$PORT") \
            --shm-size=1g --ulimit host \
            -e SLOT_PORT="$PORT" -e SLOT_NAME="$NAME" \
            "${env_args[@]}" \
            -v "$DIR/home:/home/player" \
            -v "$DIR/library:/library" \
            -v "$REAL_STEAMAPPS:/library/steamapps:O,upperdir=$DIR/upper,workdir=$DIR/work" \
            $(lib32_args) \
            "$IMAGE"
        ;;
    login)
        slot "${2:-}"
        host_sock="${XDG_RUNTIME_DIR:?}/${WAYLAND_DISPLAY:?}"
        [ -S "$host_sock" ] || { echo "no host wayland socket at $host_sock" >&2; exit 1; }
        podman container exists "$NAME" && podman stop -t 10 "$NAME" >/dev/null
        mkdir -p "$DIR/home" "$DIR/library/steamapps" "$DIR/upper" "$DIR/work"
        # Same HOME and library overlay as the slot; no published ports.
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
    down) slot "${2:-}"; podman stop -t 10 "$NAME" ;;
    logs) slot "${2:-}"; podman logs -f "$NAME" ;;
    status)
        podman ps -a --filter name=oc-steam- --format '{{.Names}}\t{{.Status}}\t{{.Ports}}'
        for s in a b; do
            slot "$s"
            podman container exists "$NAME" || continue
            echo "== $NAME"
            podman exec "$NAME" pgrep -a -f 'gamescope|steamwebhelper -no|steamrt64/steam |sunshine|labwc' \
                | cut -c1-160 || true
        done
        ;;
    shot)
        slot "${2:-}"
        pexec "$NAME" grim /home/player/slot-shot.png
        echo "$DIR/home/slot-shot.png"
        ;;
    launch)
        slot "${2:-}"; [ -n "${3:-}" ] || { echo "usage: $0 launch a|b <appid>" >&2; exit 2; }
        # Forwarded to the already running Steam of that sandbox via its HOME pipe.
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
        echo "usage: $0 build | up a|b | down a|b | logs a|b | status | shot a|b | launch a|b <appid> | type a|b <text> | key a|b <key>..." >&2
        exit 2
        ;;
esac
