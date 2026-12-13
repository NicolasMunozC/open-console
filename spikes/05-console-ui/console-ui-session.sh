#!/usr/bin/env bash
# Spike 05: player entrypoint wrapper. Starts the console launcher (Tauri 2)
# in the slot's labwc once wayland-0 exists, restarts it if it exits, then
# hands over to the unchanged T3 entrypoint (PipeWire, labwc, Sunshine).
#
# Env: CONSOLE_UI=0 skips the launcher. UI_BACKEND=wayland (default) or x11
# (labwc's Xwayland on :0). Any WEBKIT_* / GDK_* variable passed to the
# container reaches the app unchanged.
set -euo pipefail
export XDG_RUNTIME_DIR=/tmp/xdg-player
LOGDIR="$HOME/.local/state/open-console"
mkdir -p -m 0700 "$XDG_RUNTIME_DIR"
mkdir -p "$LOGDIR"
UILOG="$LOGDIR/console-ui.log"

if [ "${CONSOLE_UI:-1}" = 1 ]; then
    (
        for _ in $(seq 100); do [ -S "$XDG_RUNTIME_DIR/wayland-0" ] && break; sleep 0.2; done
        sleep 1 # let the entrypoint set the output mode first
        export WAYLAND_DISPLAY=wayland-0 NO_AT_BRIDGE=1
        while true; do
            if [ "${UI_BACKEND:-wayland}" = x11 ]; then
                export GDK_BACKEND=x11 DISPLAY=:0
            else
                export GDK_BACKEND=wayland
            fi
            echo "[ui-wrap] exec epoch_ms=$(date +%s%3N) backend=$GDK_BACKEND groups=$(id -G)" >>"$UILOG"
            open-console-ui >>"$UILOG" 2>&1 && rc=0 || rc=$?
            echo "[ui-wrap] exited rc=$rc epoch_ms=$(date +%s%3N)" >>"$UILOG"
            sleep 2
        done
    ) &
fi
exec /usr/local/bin/steam-slot-entrypoint-t3 "$@"
