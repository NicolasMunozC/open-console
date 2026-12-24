#!/bin/bash
# Source-side cancellation for an opening game (T6b2). Runs as uid 1000 in the
# profile namespaces next to launch.sh; never closes Steam, the profile or the
# console. Prints one outcome token: cancelled | cancel_requested.
set -u
source=${1:-}
game=${2:-}
HOME="${HOME:-/home/player}"
RUNTIME="${XDG_RUNTIME_DIR:-/tmp/xdg-player}"
PENDING_FILE="$RUNTIME/steam.pending"

starttime() {
    sed 's/^.*) //' "/proc/$1/stat" 2>/dev/null | awk '{print $20}'
}

alive_identity() { # pid starttime
    local st
    st=$(awk '/^State:/{print $2; exit}' "/proc/$1/status" 2>/dev/null) || return 1
    [ -n "$st" ] && [ "$st" != Z ] || return 1
    [ "$(starttime "$1")" = "$2" ]
}

case "$source" in
    steam)
        [[ "$game" =~ ^[0-9]+$ ]] || { printf 'cancel_requested\n'; exit 0; }
        if [ -f "$PENDING_FILE" ] && [ ! -L "$PENDING_FILE" ]; then
            p_game="" p_pid="" p_start="" p_wpid="" p_wstart="" p_lid="" p_off=""
            IFS=' ' read -r p_game p_pid p_start p_wpid p_wstart p_lid p_off \
                < <(timeout 1 cat -- "$PENDING_FILE" 2>/dev/null) || true
            if [ "${p_game:-}" = "$game" ] && [[ "${p_wpid:-}" =~ ^[0-9]+$ ]] \
                && [[ "${p_wstart:-}" =~ ^[0-9]+$ ]] \
                && alive_identity "$p_wpid" "$p_wstart"; then
                kill -TERM "$p_wpid" 2>/dev/null || true
                for _ in $(seq 1 20); do
                    alive_identity "$p_wpid" "$p_wstart" || break
                    sleep 0.05
                done
                if alive_identity "$p_wpid" "$p_wstart"; then
                    kill -KILL "$p_wpid" 2>/dev/null || true
                fi
                rm -f -- "$PENDING_FILE" 2>/dev/null || true
            fi
        fi
        # The source may already hold the launch request (the URL was handed
        # to Steam); stopping the local watcher cannot unsend it.
        printf 'cancel_requested\n'
        ;;
    *)
        printf 'cancel_requested\n'
        ;;
esac
exit 0
