#!/bin/bash
# Spike 07 test session (replaces only /usr/local/bin/oc-slot-session).
# Runs as uid 1000 in the product's session mount+PID namespace P, starts
# real headless labwc + Xwayland, fake PipeWire/pulse sockets, and the
# WebKitGTK launcher under a restart supervisor (as T6d will).
set -euo pipefail

export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/oc-session/run}"
export WAYLAND_DISPLAY=wayland-0
export LANG=en_US.UTF-8
export WLR_BACKENDS=headless
export WLR_LIBINPUT_NO_DEVICES=1
export WLR_HEADLESS_OUTPUTS=1
export WLR_RENDERER="${WLR_RENDERER:-pixman}"
export OC_LAUNCHER_LOG="$HOME/launcher.log"

LOGDIR="$HOME/logs"
mkdir -p "$LOGDIR" "$XDG_RUNTIME_DIR/pulse" "$XDG_RUNTIME_DIR"
: > "$OC_LAUNCHER_LOG"

log() { printf '[spike-session] %s\n' "$*"; }

dummy_pid=""
labwc_pid=""
sup_pid=""
vkbd_pid=""
cleanup() {
    trap - TERM INT
    log "stopping"
    [ -n "$sup_pid" ] && kill -TERM "$sup_pid" 2>/dev/null || true
    pkill -TERM -x open-console-launcher 2>/dev/null || true
    [ -n "$vkbd_pid" ] && kill -TERM "$vkbd_pid" 2>/dev/null || true
    [ -n "$labwc_pid" ] && kill -TERM "$labwc_pid" 2>/dev/null || true
    [ -n "$dummy_pid" ] && kill -TERM "$dummy_pid" 2>/dev/null || true
    wait 2>/dev/null || true
    exit 0
}
trap cleanup TERM INT

python3 - <<'PY' &
import os, signal, socket, sys, time
rt = os.environ["XDG_RUNTIME_DIR"]
paths = [os.path.join(rt, "pipewire-0"), os.path.join(rt, "pulse", "native")]
socks = []
for p in paths:
    try:
        os.unlink(p)
    except FileNotFoundError:
        pass
    os.makedirs(os.path.dirname(p), exist_ok=True)
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    s.bind(p)
    s.listen(1)
    socks.append(s)
signal.signal(signal.SIGTERM, lambda *a: sys.exit(0))
while True:
    time.sleep(1)
PY
dummy_pid=$!

labwc >"$LOGDIR/labwc.log" 2>&1 &
labwc_pid=$!
for _ in $(seq 100); do
    [ -S "$XDG_RUNTIME_DIR/wayland-0" ] && [ -S /tmp/.X11-unix/X0 ] && break
    kill -0 "$labwc_pid" 2>/dev/null || { log "labwc exited before sockets"; exit 1; }
    sleep 0.1
done
[ -S "$XDG_RUNTIME_DIR/wayland-0" ] && [ -S /tmp/.X11-unix/X0 ] || { log "missing sockets"; exit 1; }
[ -S "$XDG_RUNTIME_DIR/pipewire-0" ] || sleep 0.3
timeout 2 wlr-randr --output HEADLESS-1 --custom-mode 1920x1080 >/dev/null 2>&1 || true
log "labwc ready pid=$labwc_pid"

# Headless labwc has no input devices, so wl_seat has no keyboard capability
# and no client ever gets keyboard focus. Hold one virtual keyboard open; it
# sends no input events.
/usr/local/bin/oc-vkbd-hold >"$LOGDIR/vkbd.log" 2>&1 &
vkbd_pid=$!
for _ in $(seq 50); do
    grep -q 'held virtual keyboard' "$LOGDIR/vkbd.log" 2>/dev/null && break
    sleep 0.05
done
log "virtual keyboard holder pid=$vkbd_pid $(cat "$LOGDIR/vkbd.log" 2>/dev/null || true)"

(
    while :; do
        /usr/local/bin/open-console-launcher >>"$HOME/launcher-supervisor.log" 2>&1 &
        lp=$!
        printf '%s\n' "$lp" > "$HOME/launcher.pid"
        rc=0
        wait "$lp" || rc=$?
        printf '[launcher-supervisor] exited pid=%s rc=%s\n' "$lp" "$rc" >>"$HOME/launcher-supervisor.log"
        sleep 0.3
    done
) &
sup_pid=$!
log "launcher supervisor pid=$sup_pid"

printf 'ready\n' >&3 2>/dev/null || true
exec 3>&- 2>/dev/null || true

rc=0
wait "$labwc_pid" || rc=$?
log "labwc exited rc=$rc"
cleanup
