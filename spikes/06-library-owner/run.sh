#!/usr/bin/env bash
# Spike phase-1 T3: library owner vs non-owner profiles over one shared
# library, on top of the T1 mechanism (per-profile mount + pid namespace).
# Two probe slots (p, q) share one profile store and one fake library, so the
# "owner updates only while nobody else has the library mounted" rule can be
# exercised for real. No Steam unless told (action `steam`, human step).
#
# Usage: ./run.sh build | init | init-human
#        ./run.sh up p|q | down p|q | logs p|q
#        ./run.sh pick p|q <profile> <open|owner|nonowner> [launch|update|steam]
#        ./run.sh stop p|q
#        ./run.sh udevdb p|q    optional /run/udev/data entries for the slot's evdev
#                                nodes (libmanette/WebKitGTK; Steam does not need
#                                them, spike 03)
#        ./run.sh status p|q       session PIDs, active profile, library holders
#        ./run.sh report <profile> the profile's own report (what it saw and wrote)
#        ./run.sh upper <profile>  the profile's library upper dir (files + size)
#        ./run.sh lower p          stat + sha256 of the library as the slot sees it
#        ./run.sh holders          who has the library mounted right now
#
# LIBRARY=real ./run.sh up p mounts the real Steam library (read-only) instead
# of the fake one; only the human steps use it.
set -euo pipefail
export LC_ALL=C
cd "$(dirname "$0")"

IMAGE=localhost/open-console-library-owner:spike
ST="$(cd .. && pwd)/.state/library-owner"
REAL_STEAMAPPS="${REAL_STEAMAPPS:-$HOME/.local/share/Steam/steamapps}"

slot() {
    case "${1:-}" in
        # TAG/SGID reuse the installed host udev rule entries oc-probe-p/q
        # (host groups oc-probe-p=102002, oc-probe-q=102003; container gids
        # 2003/2004 map to them under keep-id + /etc/subgid 100000:65536), so
        # no host rule or group change is needed.
        p) NAME=oc-lib-owner-p; PORT=49289; SGID=2003; TAG=oc-probe-p ;;
        q) NAME=oc-lib-owner-q; PORT=49389; SGID=2004; TAG=oc-probe-q ;;
        *) echo "slot must be p or q" >&2; exit 2 ;;
    esac
}

# Sunshine port layout relative to the base port (see docs/spikes/01); no
# client is needed for the fake-library run, but the human step streams.
publish_args() {
    local p=$1
    for o in -5 0 1 21; do printf -- '-p %d:%d/tcp ' $((p + o)) $((p + o)); done
    for o in 9 10 11 13; do printf -- '-p %d:%d/udp ' $((p + o)) $((p + o)); done
}

# CDI injects only 64-bit NVIDIA userspace; real Steam and Proton need the
# 32-bit libs too (phase-0 T2). Driver-matched host files, read-only.
lib32_args() {
    pacman -Qlq lib32-nvidia-utils 2>/dev/null | while read -r f; do
        case "$f" in /usr/lib32/*/ | */) continue ;; /usr/lib32/*) ;; *) continue ;; esac
        [ -e "$f" ] && printf -- '-v %s:%s:ro ' "$f" "$f"
    done
}

rotate_upper() { # $1 profile: archive lib-upper + lib-work + lib-tool-work as evidence, start empty
    local p=$1 t
    if [ -n "$(ls -A "$ST/profiles/$p/lib-upper" 2>/dev/null)" ] \
        || [ -n "$(ls -A "$ST/profiles/$p/lib-work" 2>/dev/null)" ] \
        || [ -n "$(ls -A "$ST/profiles/$p/lib-tool-work" 2>/dev/null)" ]; then
        t=$(date -u +%Y%m%dT%H%M%SZ)
        [ -d "$ST/profiles/$p/lib-upper" ] && mv "$ST/profiles/$p/lib-upper" "$ST/profiles/$p/lib-upper.$t"
        [ -d "$ST/profiles/$p/lib-work" ] && mv "$ST/profiles/$p/lib-work" "$ST/profiles/$p/lib-work.$t"
        [ -d "$ST/profiles/$p/lib-tool-work" ] && mv "$ST/profiles/$p/lib-tool-work" "$ST/profiles/$p/lib-tool-work.$t"
    fi
    mkdir -p "$ST/profiles/$p/lib-upper/common" "$ST/profiles/$p/lib-work" "$ST/profiles/$p/lib-tool-work"
}

rootexec() {
    podman exec -u 0 -e OC_SLOT_NAME="$NAME" -e OC_LIBRARY_OWNER="${OC_LIBRARY_OWNER:-a}" \
        ${OC_FAULT:+-e OC_FAULT="$OC_FAULT"} "$NAME" "$@"
}
gen() { yes "$2" 2>/dev/null | head -c "$3" > "$1" || true; }   # deterministic fake file

case "${1:-}" in
    build) podman build -t "$IMAGE" . ;;
    init)
        # One fake Steam library (the overlay lower layer) and two profiles.
        # Deterministic content so sha256 can be quoted in the report.
        L=$ST/library
        mkdir -p "$L/common/FakeGame" "$L/common/OtherGame" \
                 "$L/compatdata/100/pfx/drive_c/users/steamuser/Saved Games/fake" \
                 "$L/shadercache/100" "$L/downloading"
        printf '%s\n' '"libraryfolders"' '{' '	"0"' '	{' '		"path"		"/library"' '	}' '}' > "$L/libraryfolders.vdf"
        cat > "$L/appmanifest_100.acf" <<'EOF'
"AppState"
{
	"appid"		"100"
	"name"		"FakeGame"
	"StateFlags"	"4"
	"buildid"	"1"
	"BytesToDownload"	"1048576"
}
EOF
        cat > "$L/appmanifest_200.acf" <<'EOF'
"AppState"
{
	"appid"		"200"
	"name"		"OtherGame"
	"StateFlags"	"4"
	"buildid"	"1"
}
EOF
        # Always rewritten: the fake library is a fixture, not state.
        gen "$L/common/FakeGame/game.bin" 'FAKE-GAME-BUILD-1' 1048576
        printf 'a file Steam removes while updating\n' > "$L/common/FakeGame/obsolete.txt"
        gen "$L/common/OtherGame/other.bin" 'OTHER-GAME' 4096
        printf 'save from the desktop\n' > "$L/compatdata/100/pfx/drive_c/users/steamuser/Saved Games/fake/save.dat"
        printf 'cache from the desktop\n' > "$L/shadercache/100/pipe_cache.db"
        # a = library owner, b and c = non-owner profiles (b is also the
        # profile of the T1 baseline run). Fresh uppers/work dirs per init so
        # every run starts clean; the previous ones stay as evidence under
        # lib-upper.<timestamp> (a spike never deletes what it measured).
        for p in a b c; do
            mkdir -p "$ST/profiles/$p/home"
            [ -f "$ST/profiles/$p/home/IDENTITY" ] || echo "profile $p" > "$ST/profiles/$p/home/IDENTITY"
            rotate_upper "$p"
        done
        # Fresh holders dir: holders of an earlier run must not block this one
        # (the previous dir stays as evidence). Start the slots after init.
        if [ -n "$(ls -A "$ST/holders" 2>/dev/null)" ]; then
            mv "$ST/holders" "$ST/holders.$(date -u +%Y%m%dT%H%M%SZ)"
        fi
        mkdir -p "$ST/holders" "$ST/slots/p" "$ST/slots/q"
        chmod 755 "$ST/holders"
        find "$ST" -maxdepth 2 | sort
        ;;
    init-human)
        # Human step: real Steam needs the phase-0 signed-in HOMEs as the two
        # profiles' HOMEs. Copies; the phase-0 state is never written.
        for p in a b; do
            src="$(cd .. && pwd)/.state/steam-$p/home"
            [ -d "$src" ] || { echo "missing $src (phase-0 Steam sign-in)" >&2; exit 1; }
            if [ -d "$ST/profiles/$p/home/.local/share/Steam" ]; then
                echo "profiles/$p/home already has a Steam install; leaving it" >&2
                continue
            fi
            mkdir -p "$ST/profiles/$p/home"
            cp -a "$src/." "$ST/profiles/$p/home/"
            echo "profiles/$p/home <- $src ($(du -sh "$ST/profiles/$p/home" | cut -f1))"
        done
        for p in a b; do
            mkdir -p "$ST/profiles/$p/lib-upper/common" "$ST/profiles/$p/lib-work" "$ST/profiles/$p/lib-tool-work"
        done
        mkdir -p "$ST/holders" "$ST/slots/p" "$ST/slots/q"
        ;;
    up)
        S=${2:-}; slot "$S"
        LIB_SRC=$ST/library
        if [ "${LIBRARY:-fake}" = real ]; then LIB_SRC=$REAL_STEAMAPPS; fi
        [ -d "$LIB_SRC" ] || { echo "no library at $LIB_SRC" >&2; exit 1; }
        # A stopped slot leaves its holder files behind; a fresh start expires
        # them (in the product ocd owns holder expiry; see the report).
        rm -f "$ST/holders/$NAME".*
        # Per-slot input stack (T3/T1): oc-devtag.so tags Sunshine's uhid pads
        # with @$TAG; the in-container broker (needs OC_SLOT_TAG) binds only
        # those tagged nodes into the shared /dev, which propagates to the
        # session and profile mount namespaces; the host udev rule gives them
        # to root:oc-probe-p/q 0660 and the slot processes carry the matching
        # group (OC_SLOT_GID -> host getent group oc-probe-p/q gid).
        # shellcheck disable=SC2046
        podman run -d --rm --init --name "$NAME" --hostname "$NAME" \
            --userns=keep-id --user 0 --security-opt no-new-privileges \
            --cap-add SYS_ADMIN \
            --device nvidia.com/gpu=all --device /dev/uhid \
            --network=pasta $(publish_args "$PORT") \
            --shm-size=1g --ulimit host \
            -e SLOT_PORT="$PORT" -e SLOT_NAME="$NAME" -e SLOT_GAMEPAD=xone \
            -e OC_SLOT_NAME="$NAME" -e OC_LIBRARY_OWNER=a \
            -e SUNSHINE_PRELOAD=/usr/local/lib/oc-devtag.so \
            -e OC_SLOT_TAG="$TAG" -e OC_DEVTAG_DEBUG=1 \
            -e OC_BROKER=1 -e OC_SLOT_GID="$SGID" \
            -v /dev:/run/oc-host-dev:ro \
            -v "$ST/slots/$S:/var/lib/oc-slot" \
            -v "$ST/profiles:/run/oc-profiles" \
            -v "$LIB_SRC:/run/oc-library:ro" \
            -v "$ST/holders:/run/oc-library-holders" \
            $(lib32_args) \
            "$IMAGE"
        ;;
    down)
        slot "${2:-}"; podman stop -t 10 "$NAME"
        for _ in $(seq 20); do podman container exists "$NAME" || break; sleep 0.5; done
        ;;
    logs) slot "${2:-}"; podman logs "$NAME" ;;
    pick) slot "${2:-}"; rootexec oc-profile pick "${3:?profile}" "${4:?mode}" "${5:-launch}" ;;
    stop) slot "${2:-}"; rootexec oc-profile stop ;;
    udevdb)
        slot "${2:-}"
        # Optional workaround (spike 05): fake udev database entries so a
        # libudev consumer that requires ID_INPUT_JOYSTICK (WebKitGTK's
        # libmanette Gamepad API) sees the node. Steam detected a hot-plugged
        # broker pad without udev in spike 03, so Steam does not need this.
        # /run is shared with the profile view; setup-a.sh also writes entries
        # for the nodes present when a profile starts.
        rootexec sh -c '
            mkdir -p /run/udev/data
            for n in /sys/class/input/event*; do
                [ -e "/dev/input/${n##*/}" ] || continue
                mm=$(cat "$n/dev")
                printf "E:ID_INPUT=1\nE:ID_INPUT_JOYSTICK=1\n" > "/run/udev/data/c$mm"
                echo "udevdb: c$mm (${n##*/})"
            done'
        ;;
    status)
        slot "${2:-}"
        rootexec sh -c 'for c in sunshine labwc Xwayland pipewire wireplumber; do
                printf "%-16s %s\n" "$c" "$(pgrep -x "$c" -d, || echo -)"; done
            echo "session mnt ns: mnt:[$(stat -L -c %i /run/oc-ctl/session.mnt)]"
            oc-profile status'
        ;;
    report)
        cat "$ST/profiles/${2:?profile}/home/.oc-game/report.txt"
        ;;
    upper)
        u=$ST/profiles/${2:?profile}/lib-upper
        echo "upper $2: $(du -sh "$u" | cut -f1) ($(find "$u" -type f | wc -l) files)"
        (cd "$u" && find . -mindepth 1 -maxdepth 3 | sort | sed 's/^/  /')
        (cd "$u" && find . -type f -exec stat -c '  %s %n' {} + | sort -k2)
        ;;
    lower)
        slot "${2:-}"
        # The library as the slot sees it: the read-only bind mounted in R.
        rootexec sh -c 'findmnt -n -o TARGET,SOURCE,FSTYPE,OPTIONS /run/oc-library
            cd /run/oc-library && find . -type f -exec stat -c "%Y %s %n" {} + | sort \
            && find . -type f -exec sha256sum {} + | sort -k2'
        ;;
    reset)
        # Fresh upper/work dir for one profile (evidence phase boundary); the
        # previous dir stays as lib-upper.<timestamp>. Refused while any slot
        # has the library mounted.
        p=${2:?profile}
        [ -z "$(ls -A "$ST/holders" 2>/dev/null)" ] || { echo "stop the slots first: $(ls -A "$ST/holders" | tr '\n' ' ')" >&2; exit 1; }
        rotate_upper "$p"
        echo "profiles/$p: fresh lib-upper + lib-work"
        ;;
    real-snapshot)
        # Read-only, bounded fingerprint of the REAL Steam library, for the
        # human steps: names + mtimes + sizes (a content hash would read tens
        # of GB). Never writes anything.
        L=$REAL_STEAMAPPS
        [ -d "$L" ] || { echo "no library at $L" >&2; exit 1; }
        printf 'common bytes:   %s\n' "$(du -sb "$L/common" | cut -f1)"
        printf 'game dirs:      %s\n' "$(find "$L/common" -mindepth 1 -maxdepth 1 -type d | wc -l)"
        printf 'fingerprint:    %s\n' "$({ stat -c '%Y %s %n' "$L"/appmanifest_*.acf; find "$L/common" -maxdepth 4 -printf '%T@ %s %p\n'; } | sort | sha256sum | cut -d' ' -f1)"
        ;;
    holders)
        for f in "$ST"/holders/*; do
            [ -e "$f" ] || continue
            printf '  %s: %s\n' "${f##*/}" "$(cat "$f")"
        done
        [ -n "$(ls -A "$ST/holders" 2>/dev/null)" ] || echo "  (none)"
        ;;
    *) sed -n '2,20p' "$0" >&2; exit 2 ;;
esac
