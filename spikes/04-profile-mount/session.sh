#!/usr/bin/env bash
# Spike phase-1 T1: the slot session (no profile, no Steam). Trimmed copy of
# the T3 entrypoint: private D-Bus + supervised PipeWire/WirePlumber/pulse,
# headless labwc (its Xwayland is DISPLAY=:0), then Sunshine as the last
# process (exec). HOME is the slot state dir /var/lib/oc-slot, never a
# profile HOME; /home/player stays the empty mount point for profiles.
set -euo pipefail

SLOT_PORT="${SLOT_PORT:-49189}"
SLOT_NAME="${SLOT_NAME:-oc-probe-p}"
SLOT_RES="${SLOT_RES:-1920x1080}"
SLOT_GAMEPAD="${SLOT_GAMEPAD:-xone}"

export XDG_RUNTIME_DIR=/tmp/xdg-player
mkdir -p -m 0700 "$XDG_RUNTIME_DIR"
export LANG=C.UTF-8
LOGDIR="$HOME/logs"
mkdir -p "$LOGDIR"
log() { printf '[slot] %s\n' "$*"; }

eval "$(dbus-launch --sh-syntax)"
supervise() {
    local name=$1; shift
    (
        while true; do
            "$@" >>"$LOGDIR/$name.log" 2>&1 && rc=0 || rc=$?
            echo "[slot] $(date +%T) $name exited ($rc)" >>"$LOGDIR/$name.log"
            sleep 1
        done
    ) &
}
supervise pipewire pipewire
for _ in $(seq 50); do [ -S "$XDG_RUNTIME_DIR/pipewire-0" ] && break; sleep 0.1; done
supervise wireplumber wireplumber
supervise pipewire-pulse pipewire-pulse
for _ in $(seq 50); do pactl info >/dev/null 2>&1 && break; sleep 0.2; done
log "pipewire: $(pactl info 2>/dev/null | grep -E '^Server Name' || echo 'pulse not answering')"

export WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_HEADLESS_OUTPUTS=1
labwc >>"$LOGDIR/labwc.log" 2>&1 &
for _ in $(seq 50); do [ -S "$XDG_RUNTIME_DIR/wayland-0" ] && break; sleep 0.2; done
[ -S "$XDG_RUNTIME_DIR/wayland-0" ] || { log "labwc did not create wayland-0"; exit 1; }
export WAYLAND_DISPLAY=wayland-0
wlr-randr --output HEADLESS-1 --custom-mode "$SLOT_RES" || log "wlr-randr failed"

mkdir -p "$HOME/.config/sunshine"
cat > "$HOME/.config/sunshine/sunshine.conf" <<EOF
sunshine_name = $SLOT_NAME
port = $SLOT_PORT
capture = wlr
encoder = nvenc
origin_web_ui_allowed = lan
min_log_level = ${SUNSHINE_LOG_LEVEL:-info}
gamepad = $SLOT_GAMEPAD
EOF
cat > "$HOME/.config/sunshine/apps.json" <<'EOF'
{ "env": {}, "apps": [ { "name": "Open Console", "image-path": "" } ] }
EOF
[ -f "$HOME/.config/sunshine/sunshine_state.json" ] || sunshine --creds slot slot >/dev/null 2>&1 || true

export DISPLAY=:0
if [ -n "${SUNSHINE_PRELOAD:-}" ]; then export LD_PRELOAD="$SUNSHINE_PRELOAD"; fi
log "starting sunshine on base port $SLOT_PORT (no profile mounted)"
exec sunshine "$HOME/.config/sunshine/sunshine.conf"
