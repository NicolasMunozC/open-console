#!/usr/bin/env bash
# Session part of the console entrypoint (uid 1000, no_new_privs, CapBnd 0, in
# the session mount+PID namespace P with its own /proc). HOME is the console
# session state /var/lib/oc-slot (the root/ state is hidden); no profile is
# visible here.
set -euo pipefail

SLOT_PORT="${OC_PORT:?OC_PORT is not set}"
SLOT_NAME="${OC_NAME:-Open Console}"
SLOT_RES="${OC_RES:-1920x1080}"
SLOT_GAMEPAD="${OC_SLOT_GAMEPAD:-xone}"
export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/oc-session/run}"
export LANG=en_US.UTF-8

[ -d "$XDG_RUNTIME_DIR" ] || { echo "[slot] runtime dir $XDG_RUNTIME_DIR missing" >&2; exit 1; }
[ -d /tmp/.X11-unix ] || { echo "[slot] /tmp/.X11-unix missing" >&2; exit 1; }
LOGDIR="$HOME/logs"
mkdir -p "$LOGDIR"
log() { printf '[slot] %s\n' "$*"; }

# Private session bus and audio: nothing is shared with the host desktop.
eval "$(dbus-launch --sh-syntax)"
supervise() {
    local name=$1; shift
    (
        while true; do
            "$@" >>"$LOGDIR/$name.log" 2>&1 && rc=0 || rc=$?
            log "$name exited ($rc); restarting in 1 s"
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

# Headless wlroots compositor; labwc starts its own Xwayland on :0.
export WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_HEADLESS_OUTPUTS=1
labwc >>"$LOGDIR/labwc.log" 2>&1 &
for _ in $(seq 50); do [ -S "$XDG_RUNTIME_DIR/wayland-0" ] && break; sleep 0.2; done
[ -S "$XDG_RUNTIME_DIR/wayland-0" ] || { log "labwc did not create wayland-0"; exit 1; }
export WAYLAND_DISPLAY=wayland-0
wlr-randr --output HEADLESS-1 --custom-mode "$SLOT_RES" || log "wlr-randr failed; keeping default mode"

wait_socket() { # path
    for _ in $(seq 100); do [ -S "$1" ] && return 0; sleep 0.2; done
    log "missing session socket $1"
    exit 1
}
wait_socket "/tmp/.X11-unix/X0"
wait_socket "$XDG_RUNTIME_DIR/pipewire-0"
wait_socket "$XDG_RUNTIME_DIR/pulse/native"

# Random Sunshine web UI password per console, generated once, stored 0600
# under session/ (host path .../consoles/<n>/session/sunshine-web-password),
# never printed in logs. Username stays "slot".
PASSFILE="$HOME/sunshine-web-password"
if [ -L "$PASSFILE" ]; then log "refusing symlink $PASSFILE"; exit 1; fi
if [ ! -s "$PASSFILE" ]; then
    tmp="$HOME/.sunshine-web-password.tmp"
    ( umask 077; openssl rand -hex 24 | tr -d '\n' > "$tmp" )
    [ -s "$tmp" ] || { log "cannot generate Sunshine web password"; exit 1; }
    chmod 0600 "$tmp"
    mv -f "$tmp" "$PASSFILE"
fi
chmod 0600 "$PASSFILE"
if [ ! -f "$PASSFILE" ] || [ ! -s "$PASSFILE" ]; then log "Sunshine password file missing"; exit 1; fi

# Sunshine identity and config persist in the console session state dir.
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

# Set web UI credentials only once so paired-client state is never reset.
if [ ! -f "$HOME/.config/sunshine/sunshine_state.json" ]; then
    PASS=$(cat "$PASSFILE")
    sunshine --creds slot "$PASS" >/dev/null 2>&1 || true
    unset PASS
fi
unset PASSFILE

# Input: tag Sunshine's virtual devices with the per-console slot tag.
export DISPLAY=:0
export OC_SLOT_TAG="${OC_SLOT_TAG:?OC_SLOT_TAG is not set}"
export LD_PRELOAD="${SUNSHINE_PRELOAD:-/usr/local/lib/oc-devtag.so}"
[ -f "$LD_PRELOAD" ] || { log "missing devtag shim $LD_PRELOAD"; exit 1; }

# Root-only readiness marker inherited on fd 3; PipeWire, Wayland, Xwayland
# sockets and Sunshine credentials/config are ready and Sunshine execs next.
printf 'ready\n' >&3 2>/dev/null || true
exec 3>&- 2>/dev/null || true
log "starting sunshine on base port $SLOT_PORT as '$SLOT_NAME'"
exec sunshine "$HOME/.config/sunshine/sunshine.conf"
