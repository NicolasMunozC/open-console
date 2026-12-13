#!/usr/bin/env bash
# Spike 05: Tauri 2 console launcher inside probe slot q (no Steam, no library).
#
# Usage: ./run.sh build              builder image, cargo build (cached), slot image
#        ./run.sh up | down | logs | status
#        ./run.sh uilog              the launcher's log (app + page lines)
#        ./run.sh shot               grim screenshot inside the slot -> path
#        ./run.sh pad [oc-pad args]  a uhid pad tagged for this slot that presses buttons
#        ./run.sh restart-ui         kill the launcher (the wrapper restarts it: cold start)
#        ./run.sh udevdb             write a minimal udev db entry (ID_INPUT_JOYSTICK=1) for each
#                                    /dev/input/event* in the slot (libmanette needs it; no udevd here)
#        ./run.sh focus              one virtual-keyboard key (wtype) so labwc activates the window
#        ./run.sh stats              RSS of the launcher processes, image and binary sizes
#
# Env for up: UI_BACKEND=wayland|x11, CONSOLE_UI=0, and any WEBKIT_*/GDK_* variable.
# Same slot shape as spikes/03 `up q` (uhid, devtag, broker, per-slot group 2004),
# but its own HOME under spikes/.state/console-ui/home.
set -euo pipefail
cd "$(dirname "$0")"

IMAGE=localhost/open-console-ui:spike
BUILDER=localhost/open-console-ui-builder:spike
STATE="$(cd .. && pwd)/.state/console-ui"
NAME=oc-probe-q PORT=49289 SGID=2004
HOME_DIR="$STATE/home"

publish_args() {
    for o in -5 0 1 21; do printf -- '-p %d:%d/tcp ' $((PORT + o)) $((PORT + o)); done
    for o in 9 10 11 13; do printf -- '-p %d:%d/udp ' $((PORT + o)) $((PORT + o)); done
}

pexec() {
    podman exec -u 1000 -e HOME=/home/player -e XDG_RUNTIME_DIR=/tmp/xdg-player \
        -e WAYLAND_DISPLAY=wayland-0 "$@"
}

case "${1:-}" in
    build)
        mkdir -p "$STATE/cargo" "$STATE/out"
        podman build --target builder -t "$BUILDER" .
        podman run --rm --userns=keep-id --user 1000 --network=pasta \
            -v "$PWD:/src" -v "$STATE/cargo:/cargo" -v "$STATE/out:/out" \
            -e CARGO_HOME=/cargo/home -e CARGO_TARGET_DIR=/cargo/target -w /src/src-tauri \
            --entrypoint /bin/sh "$BUILDER" -euc '
                cargo build --release
                cp /cargo/target/release/open-console-ui /out/open-console-ui
                gcc -O2 -Wall -Wextra -o /out/oc-pad /src/probe/oc-pad.c'
        podman build --build-context bin="$STATE/out" -t "$IMAGE" .
        ls -l "$STATE/out"
        ;;
    up)
        mkdir -p "$HOME_DIR"
        env_args=()
        for v in $(compgen -v | grep -E '^(WEBKIT_|GDK_|UI_BACKEND$|CONSOLE_UI$|SUNSHINE_LOG_LEVEL$)' || true); do
            env_args+=(-e "$v=${!v}")
        done
        # shellcheck disable=SC2046
        podman run -d --rm --name "$NAME" --hostname "$NAME" \
            --userns=keep-id --user 0 --security-opt no-new-privileges \
            --device nvidia.com/gpu=all \
            --device /dev/uhid \
            -e SUNSHINE_PRELOAD=/usr/local/lib/oc-devtag.so -e OC_SLOT_TAG="$NAME" -e OC_DEVTAG_DEBUG=1 \
            --cap-add SYS_ADMIN -v /dev:/run/oc-host-dev:ro -e OC_BROKER=1 -e OC_SLOT_GID="$SGID" \
            --network=pasta $(publish_args) \
            --shm-size=1g --ulimit host \
            -e SLOT_PORT="$PORT" -e SLOT_NAME="$NAME" -e SLOT_GAMEPAD=xone -e STEAM=0 \
            "${env_args[@]}" \
            -v "$HOME_DIR:/home/player" \
            "$IMAGE"
        ;;
    down)
        podman stop -t 10 "$NAME"
        for _ in $(seq 20); do podman container exists "$NAME" || break; sleep 0.5; done
        ;;
    logs) podman logs "$NAME" ;;
    uilog) cat "$HOME_DIR/.local/state/open-console/console-ui.log" ;;
    status)
        podman ps -a --filter name="$NAME" --format '{{.Names}}\t{{.Status}}'
        podman exec "$NAME" pgrep -a -f 'open-console-ui|WebKit|sunshine|labwc' | cut -c1-160 || true
        ;;
    shot)
        pexec "$NAME" grim /home/player/slot-shot.png
        echo "$HOME_DIR/slot-shot.png"
        ;;
    pad)
        shift
        pexec "$NAME" oc-pad --phys "oc-pad/uhid@$NAME" "$@"
        ;;
    restart-ui) pexec "$NAME" pkill -x open-console-ui ;;
    udevdb)
        # Root of the slot's user namespace; /run is the container's own tmpfs.
        podman exec -u 0 "$NAME" sh -euc '
            mkdir -p /run/udev/data
            for n in /sys/class/input/event*; do
                [ -e "/dev/input/${n##*/}" ] || continue
                mm=$(cat "$n/dev")
                printf "E:ID_INPUT=1\nE:ID_INPUT_JOYSTICK=1\n" > "/run/udev/data/c$mm"
                echo "udevdb: c$mm (${n##*/})"
            done'
        ;;
    focus) pexec "$NAME" wtype -k Shift_L ;;
    stats)
        echo "== processes (RSS kB)"
        podman exec "$NAME" ps -eo pid,rss,etime,args | grep -E 'open-console-ui|WebKit|[s]unshine|[l]abwc' | grep -v grep | cut -c1-140
        podman exec "$NAME" sh -c 'ps -eo rss,args | grep -E "open-console-ui|WebKit" | grep -v grep | awk "{s+=\$1} END {print \"launcher total RSS kB:\", s}"'
        echo "== images"
        podman image inspect --format '{{.RepoTags}} {{.Size}}' localhost/open-console-input:spike "$IMAGE"
        echo "== binary"
        ls -l "$STATE/out/open-console-ui"
        ;;
    *) sed -n '2,14p' "$0" >&2; exit 2 ;;
esac
