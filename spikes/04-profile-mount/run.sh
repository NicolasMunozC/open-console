#!/usr/bin/env bash
# Spike phase-1 T1: mount a profile into a running slot.
# One probe slot p (container oc-probe-p, base port 49189, slot group 2003 =
# host oc-probe-p), no Steam. All state in spikes/.state/profile-mount/.
#
# Usage: ./run.sh build | init | up p | down p | logs p
#        ./run.sh pick p <profile> [a|b]   host stand-in for ocd: mount + start a profile
#        ./run.sh stop p                   stop the active profile, unmount
#        ./run.sh status p                 session PIDs, active profile, its processes
#        ./run.sh view p                   what the profile processes see (their own report)
#        ./run.sh pad p [seconds]          one tagged uhid pad (@oc-probe-p) held in the slot
#        ./run.sh lower                    stat + sha256 of the fake library (lower layer)
#        ./run.sh client p | client-stream p | client-down   optional Moonlight probe client
#
# Mechanism a (default) or b, see oc-profile. OC_FAULT=<step> (see oc-profile)
# injects a failure into `pick` (fail-closed test).
set -euo pipefail
cd "$(dirname "$0")"

IMAGE=localhost/open-console-profile:spike
CLIENT_IMAGE=localhost/open-console-moonlight-probe:spike
ST="$(cd .. && pwd)/.state/profile-mount"
CLIENT_ENV="-e XDG_RUNTIME_DIR=/tmp/xdg-client -e WAYLAND_DISPLAY=wayland-0 -e QT_QPA_PLATFORM=wayland -e HOME=/home/player"

slot() {
    case "${1:-}" in
        p) NAME=oc-probe-p; PORT=49189; SGID=2003 ;;
        *) echo "slot must be p" >&2; exit 2 ;;
    esac
}

publish_args() {
    local p=$1
    for o in -5 0 1 21; do printf -- '-p %d:%d/tcp ' $((p + o)) $((p + o)); done
    for o in 9 10 11 13; do printf -- '-p %d:%d/udp ' $((p + o)) $((p + o)); done
}

rootexec() { podman exec -u 0 ${OC_FAULT:+-e OC_FAULT="$OC_FAULT"} "$NAME" "$@"; }

case "${1:-}" in
    build) podman build -t "$IMAGE" . ;;
    init)
        # Two profiles and a small fake library (NOT the real Steam library).
        for p in x y; do
            mkdir -p "$ST/profiles/$p/home" "$ST/profiles/$p/lib-upper" "$ST/profiles/$p/lib-work"
            [ -f "$ST/profiles/$p/home/IDENTITY" ] || echo "profile $p" > "$ST/profiles/$p/home/IDENTITY"
        done
        mkdir -p "$ST/library/common/FakeGame" "$ST/slot-p"
        [ -f "$ST/library/appmanifest_100.acf" ] || printf '"AppState"\n{\n\t"appid"\t"100"\n\t"name"\t"FakeGame"\n}\n' > "$ST/library/appmanifest_100.acf"
        [ -f "$ST/library/common/FakeGame/game.bin" ] || head -c 1048576 /dev/urandom > "$ST/library/common/FakeGame/game.bin"
        # Optional: reuse slot p's T3 Sunshine identity so the T3 probe client
        # (already paired with it) can stream. Copies, never writes the T3 state.
        if [ "${SEED_PAIRING:-0}" = 1 ] && [ ! -f "$ST/slot-p/.config/sunshine/sunshine_state.json" ]; then
            mkdir -p "$ST/slot-p/.config/sunshine" "$ST/moonlight"
            cp -a ../.state/input-probe/home/.config/sunshine/credentials ../.state/input-probe/home/.config/sunshine/sunshine_state.json "$ST/slot-p/.config/sunshine/"
            cp -a ../.state/moonlight-probe/.config ../.state/moonlight-probe/.cache "$ST/moonlight/"
        fi
        find "$ST" -maxdepth 3 | sort
        ;;
    up)
        slot "${2:-}"
        # shellcheck disable=SC2046
        podman run -d --rm --init --name "$NAME" --hostname "$NAME" \
            --userns=keep-id --user 0 --security-opt no-new-privileges \
            --cap-add SYS_ADMIN \
            --device nvidia.com/gpu=all --device /dev/uhid \
            --network=pasta $(publish_args "$PORT") \
            --shm-size=1g \
            -e SLOT_PORT="$PORT" -e SLOT_NAME="$NAME" -e SLOT_GAMEPAD=xone \
            -e SUNSHINE_PRELOAD=/usr/local/lib/oc-devtag.so -e OC_SLOT_TAG="$NAME" \
            -e OC_SLOT_GID="$SGID" \
            -v /dev:/run/oc-host-dev:ro \
            -v "$ST/slot-p:/var/lib/oc-slot" \
            -v "$ST/profiles:/run/oc-profiles" \
            -v "$ST/library:/run/oc-library:ro" \
            "$IMAGE"
        ;;
    down)
        slot "${2:-}"; podman stop -t 10 "$NAME"
        for _ in $(seq 20); do podman container exists "$NAME" || break; sleep 0.5; done
        ;;
    logs) slot "${2:-}"; podman logs "$NAME" ;;
    pick) slot "${2:-}"; rootexec oc-profile pick "${3:?profile}" "${4:-a}" ;;
    stop) slot "${2:-}"; rootexec oc-profile stop ;;
    status)
        slot "${2:-}"
        rootexec sh -c 'for c in sunshine labwc Xwayland pipewire wireplumber; do
                printf "%-16s %s\n" "$c" "$(pgrep -x "$c" -d, || echo -)"; done
            printf "%-16s %s\n" broker "$(pgrep -o -f "^/bin/bash /usr/local/bin/oc-input-broker" || echo -)"
            echo "session mnt ns: mnt:[$(stat -L -c %i /run/oc-ctl/session.mnt)]  root(R) mnt ns: $(readlink /proc/self/ns/mnt)"
            oc-profile status'
        ;;
    view)
        slot "${2:-}"
        rootexec sh -c 'read -r n m i rest < /run/oc-ctl/active || exit 1
            cat /run/oc-profiles/$n/home/.oc-profile/view.txt | sed -n "1,/--- mountinfo/p"
            echo "--- pads (profile view)"; cat /run/oc-profiles/$n/home/.oc-profile/pads.txt
            echo "--- xkeylog"; cat /run/oc-profiles/$n/home/.oc-profile/xkeylog.log'
        ;;
    pad)
        slot "${2:-}"
        podman exec -d -u 1000 "$NAME" oc-input-probe uhid-pad "Sunshine probe pad" \
            --phys "spike04/uhid@$NAME" --id 045e:028e --hold "${3:-60}"
        ;;
    lower)
        (cd "$ST/library" && find . -type f -exec stat -c '%Y %s %n' {} + | sort && find . -type f -exec sha256sum {} + | sort -k2)
        ;;
    client)
        slot "${2:-}"
        podman run -d --rm --name oc-moonlight-probe \
            --userns=keep-id --user 1000 --network "container:$NAME" \
            --device nvidia.com/gpu=all \
            -v "$ST/moonlight:/home/player" -e HOME=/home/player \
            "$CLIENT_IMAGE" >/dev/null
        ;;
    client-stream)
        slot "${2:-}"
        podman exec -d $CLIENT_ENV oc-moonlight-probe sh -c "moonlight stream 127.0.0.1:$PORT 'Open Console' --resolution 1280x720 --fps 30 --no-vsync >>/home/player/client.log 2>&1"
        ;;
    client-down)
        podman stop -t 5 oc-moonlight-probe
        for _ in $(seq 20); do podman container exists oc-moonlight-probe || break; sleep 0.5; done
        ;;
    *) sed -n '2,18p' "$0" >&2; exit 2 ;;
esac
