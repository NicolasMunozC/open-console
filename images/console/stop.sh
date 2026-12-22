#!/bin/bash
# Profile stop script. Runs as uid 1000 (no_new_privs, empty bounding set,
# clean env) after oc-profile has nsenter'ed into the profile mount+PID
# namespaces. It asks Steam to shut down and waits for it to exit; oc-profile
# bounds this whole script with the stop timeout and kills the profile
# namespace if it does not finish.
set -u

HOME="${HOME:-/home/player}"
RUNTIME="${XDG_RUNTIME_DIR:-/tmp/xdg-player}"
LOGDIR="$HOME/.local/state/open-console"
PIDFILE="$RUNTIME/steam.pid"

starttime() {
    sed 's/^.*) //' "/proc/$1/stat" 2>/dev/null | awk '{print $20}'
}

alive_identity() { # pid starttime
    local st
    st=$(awk '/^State:/{print $2; exit}' "/proc/$1/status" 2>/dev/null) || return 1
    [ -n "$st" ] && [ "$st" != Z ] || return 1
    [ "$(starttime "$1")" = "$2" ]
}

steam_pid=""
steam_start=""
if [ -f "$PIDFILE" ] && [ ! -L "$PIDFILE" ]; then
    IFS=' ' read -r steam_pid steam_start < <(timeout 1 cat -- "$PIDFILE" 2>/dev/null) || true
    if ! [[ "${steam_pid:-}" =~ ^[0-9]+$ && "${steam_start:-}" =~ ^[0-9]+$ ]] \
        || ! alive_identity "$steam_pid" "$steam_start"; then
        steam_pid=""
        steam_start=""
    fi
fi

if [ -n "$steam_pid" ]; then
    mkdir -p "$LOGDIR" 2>/dev/null || true
    logf="$LOGDIR/steam.log"
    if [ -L "$logf" ] || { [ -e "$logf" ] && [ ! -f "$logf" ]; }; then
        rm -f -- "$logf" 2>/dev/null || true
    fi
    timeout 5 steam -shutdown >>"$logf" 2>&1 || true
    while alive_identity "$steam_pid" "$steam_start"; do sleep 0.1; done
fi
exit 0
