#!/bin/bash
# Profile session (PID 2 after oc-reaper PID 1). Runs as uid 1000 with
# no_new_privs and an empty capability bounding set in the profile mount+PID
# namespace. It owns only the profile's private D-Bus session on the fresh
# private runtime dir; Steam and games are started by launch.sh / stopped by
# stop.sh, which oc-profile runs through nsenter + setpriv.
set -eu

HOME="${HOME:-/home/player}"
RUNTIME="${XDG_RUNTIME_DIR:-/tmp/xdg-player}"
LOGDIR="$HOME/.local/state/open-console"
PV_DIR="$HOME/.local/share/open-console/pressure-vessel"

export HOME
export LANG="${LANG:-en_US.UTF-8}"
export DISPLAY="${DISPLAY:-:0}"
export WAYLAND_DISPLAY="${WAYLAND_DISPLAY:-wayland-0}"
export XDG_RUNTIME_DIR="$RUNTIME"
export PRESSURE_VESSEL_VARIABLE_DIR="$PV_DIR"
mkdir -p "$LOGDIR" "$PV_DIR"

[ -d "$RUNTIME" ] || { printf '[profile] runtime dir %s missing\n' "$RUNTIME" >&2; exit 1; }
logf="$LOGDIR/dbus.log"
if [ -L "$logf" ] || { [ -e "$logf" ] && [ ! -f "$logf" ]; }; then
    rm -f -- "$logf" 2>/dev/null || true
fi
exec dbus-daemon --session --address="unix:path=$RUNTIME/bus" --nofork \
    >>"$logf" 2>&1
