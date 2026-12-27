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

LOG_MAX_BYTES="${OC_LOG_MAX_BYTES:-1048576}"
case "$LOG_MAX_BYTES" in ''|*[!0-9]*) LOG_MAX_BYTES=1048576 ;; esac
[ "$LOG_MAX_BYTES" -ge 64 ] || LOG_MAX_BYTES=1048576
SUPERVISE=/usr/local/lib/oc-supervise.sh
LOG_CAP=/usr/local/lib/oc-log-cap

proc_state() {
    awk '/^State:/{print $2; exit}' "/proc/$1/status" 2>/dev/null || true
}
proc_alive() { # pid not gone and not zombie
    local st
    st=$(proc_state "$1")
    [ -n "$st" ] && [ "$st" != Z ]
}

# Bounded TERM then SIGKILL; wait only after the process is gone or a zombie
# so the end path can never block on an unresponsive child.
stop_pid() {
    local p=$1 i st
    [ -n "$p" ] || return 0
    st=$(proc_state "$p")
    if [ -n "$st" ] && [ "$st" != Z ]; then
        kill -TERM "$p" 2>/dev/null || true
        for i in $(seq 1 20); do
            st=$(proc_state "$p")
            [ -z "$st" ] || [ "$st" = Z ] && break
            sleep 0.05
        done
    fi
    if [ -n "$st" ] && [ "$st" != Z ]; then
        kill -KILL "$p" 2>/dev/null || true
        for i in $(seq 1 20); do
            st=$(proc_state "$p")
            [ -z "$st" ] || [ "$st" = Z ] && break
            sleep 0.05
        done
    fi
    st=$(proc_state "$p")
    if [ -z "$st" ] || [ "$st" = Z ]; then
        wait "$p" 2>/dev/null || true
    fi
    return 0
}

labwc_pid=""
sunshine_pid=""
vkbd_sup=""
launcher_sup=""
on_stop() {
    trap - TERM INT
    log "stop requested"
    stop_pid "$launcher_sup"
    stop_pid "$vkbd_sup"
    stop_pid "$sunshine_pid"
    stop_pid "$labwc_pid"
    exit 0
}
end_error() { # message status
    local msg=$1 rc=$2
    log "$msg"
    stop_pid "$launcher_sup"
    stop_pid "$vkbd_sup"
    stop_pid "$sunshine_pid"
    stop_pid "$labwc_pid"
    exit "$rc"
}
require_labwc() {
    if ! proc_alive "$labwc_pid"; then
        end_error "labwc exited before session ready" 1
    fi
}
trap on_stop TERM INT

# Private session bus and audio: nothing is shared with the host desktop.
eval "$(timeout 5 dbus-launch --sh-syntax)"
supervise() {
    local name=$1; shift
    "$SUPERVISE" --log "$LOGDIR/$name.log" --max-bytes "$LOG_MAX_BYTES" \
        --fifo-dir "$XDG_RUNTIME_DIR" -- "$@" &
}
supervise pipewire pipewire
for _ in $(seq 50); do [ -S "$XDG_RUNTIME_DIR/pipewire-0" ] && break; sleep 0.1; done
supervise wireplumber wireplumber
# Root-owned read-only pulse config: source-client playback isolation lives
# there (silenced-binaries list + uncaptured null sink); -c bypasses configs
# in the session/profile HOME.
AUDIO_CONF=/usr/local/lib/oc-session/audio/pipewire-pulse.conf
[ -f "$AUDIO_CONF" ] || { echo "[slot] missing audio config $AUDIO_CONF" >&2; exit 1; }
supervise pipewire-pulse pipewire-pulse -c "$AUDIO_CONF"
for _ in $(seq 50); do timeout 1 pactl info >/dev/null 2>&1 && break; sleep 0.2; done
log "pipewire: $(timeout 1 pactl info 2>/dev/null | grep -E '^Server Name' || echo 'pulse not answering')"

# Headless wlroots compositor; labwc starts its own Xwayland on :0. Its
# root-owned image config (/usr/local/lib/oc-session/labwc/rc.xml, read-only)
# binds F24 to HideCursor and keeps the launcher always on top; oc-vkbd-hold
# triggers that keybind at start and after input idle (the key stays in the
# compositor keybind, never reaches clients).
export WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_HEADLESS_OUTPUTS=1
exec 4> >(exec "$LOG_CAP" "$LOGDIR/labwc.log" "$LOG_MAX_BYTES")
labwc -C /usr/local/lib/oc-session/labwc >&4 2>&1 &
labwc_pid=$!
labwc_ready=0
for _ in $(seq 100); do
    if ! proc_alive "$labwc_pid"; then
        end_error "labwc exited before creating wayland-0" 1
    fi
    if [ -S "$XDG_RUNTIME_DIR/wayland-0" ]; then labwc_ready=1; break; fi
    sleep 0.1
done
[ "$labwc_ready" = 1 ] || end_error "labwc did not create wayland-0" 1
export WAYLAND_DISPLAY=wayland-0
timeout 2 wlr-randr --output HEADLESS-1 --custom-mode "$SLOT_RES" \
    || log "wlr-randr failed; keeping default mode"
require_labwc

# T6d: headless labwc has no input devices, so wl_seat has no keyboard
# capability and no client gets keyboard focus. Hold one virtual keyboard
# device open (no key or pointer events) and supervise it with a short
# backoff; a crash never ends the stream. Own process group via oc-supervise.
"$SUPERVISE" --log "$LOGDIR/vkbd.log" --max-bytes "$LOG_MAX_BYTES" \
    --initial-delay 0.3 --max-delay 5 --fifo-dir "$XDG_RUNTIME_DIR" -- \
    /usr/local/bin/oc-vkbd-hold &
vkbd_sup=$!
for _ in $(seq 1 100); do
    grep -q 'held virtual keyboard' "$LOGDIR/vkbd.log" 2>/dev/null && break
    proc_alive "$vkbd_sup" || break
    sleep 0.05
done
if grep -q 'held virtual keyboard' "$LOGDIR/vkbd.log" 2>/dev/null; then
    log "virtual keyboard holder ready (supervisor pid $vkbd_sup)"
else
    log "virtual keyboard holder not ready yet (supervisor pid $vkbd_sup)"
fi
require_labwc

# T6d: the launcher runs in the session (uid 1000, sees /run/oc-api, never a
# profile HOME), supervised with a short backoff in its own process group.
# A crash or crash loop leaves labwc/Sunshine/the profile/the game untouched;
# logs are bounded by oc-log-cap through oc-supervise.
export NO_AT_BRIDGE=1
"$SUPERVISE" --log "$LOGDIR/launcher.log" --max-bytes "$LOG_MAX_BYTES" \
    --initial-delay 0.3 --max-delay 5 --fifo-dir "$XDG_RUNTIME_DIR" -- \
    /usr/local/bin/open-console-launcher &
launcher_sup=$!
log "launcher supervisor pid $launcher_sup"
require_labwc

wait_socket() { # path
    for _ in $(seq 100); do
        [ -S "$1" ] && return 0
        if ! proc_alive "$labwc_pid"; then
            end_error "labwc exited while waiting for $1" 1
        fi
        sleep 0.2
    done
    log "missing session socket $1"
    exit 1
}
wait_socket "/tmp/.X11-unix/X0"
wait_socket "$XDG_RUNTIME_DIR/pipewire-0"
wait_socket "$XDG_RUNTIME_DIR/pulse/native"
require_labwc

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
require_labwc

# Sunshine identity and config persist in the console session state dir.
mkdir -p "$HOME/.config/sunshine"
cat > "$HOME/.config/sunshine/sunshine.conf" <<CONF
sunshine_name = $SLOT_NAME
port = $SLOT_PORT
capture = wlr
encoder = nvenc
origin_web_ui_allowed = lan
min_log_level = ${SUNSHINE_LOG_LEVEL:-info}
gamepad = $SLOT_GAMEPAD
CONF
cat > "$HOME/.config/sunshine/apps.json" <<'APPS'
{ "env": {}, "apps": [ { "name": "Open Console", "image-path": "" } ] }
APPS
require_labwc

# Set web UI credentials only once so paired-client state is never reset.
if [ ! -f "$HOME/.config/sunshine/sunshine_state.json" ]; then
    PASS=$(cat "$PASSFILE")
    timeout 5 sunshine --creds slot "$PASS" >/dev/null 2>&1 || true
    unset PASS
fi
unset PASSFILE
require_labwc

# Input: tag Sunshine's virtual devices with the per-console slot tag.
export DISPLAY=:0
export OC_SLOT_TAG="${OC_SLOT_TAG:?OC_SLOT_TAG is not set}"
export LD_PRELOAD="${SUNSHINE_PRELOAD:-/usr/local/lib/oc-devtag.so}"
[ -f "$LD_PRELOAD" ] || { log "missing devtag shim $LD_PRELOAD"; exit 1; }
require_labwc

# Readiness must not be reported before labwc is up (checked above) and the
# Sunshine process has started.
exec 5> >(exec "$LOG_CAP" "$LOGDIR/sunshine.log" "$LOG_MAX_BYTES")
sunshine "$HOME/.config/sunshine/sunshine.conf" >&5 2>&1 < /dev/null &
sunshine_pid=$!
if ! proc_alive "$labwc_pid"; then
    end_error "labwc exited before session ready" 1
fi
if ! proc_alive "$sunshine_pid"; then
    end_error "sunshine exited before session ready" 1
fi

# Root-only readiness marker inherited on fd 3; PipeWire, Wayland, Xwayland
# sockets, Sunshine credentials/config and labwc are ready.
printf 'ready\n' >&3 2>/dev/null || true
exec 3>&- 2>/dev/null || true
log "started sunshine on base port $SLOT_PORT as '$SLOT_NAME'"

# Supervise the two stream-critical processes: if either exits, end the
# session with a non-zero status so ocd sees the console gone instead of a
# frozen stream. PipeWire services keep restarting through oc-supervise.sh.
while :; do
    wait_rc=0
    done_pid=""
    wait -n -p done_pid "$labwc_pid" "$sunshine_pid" || wait_rc=$?
    if ! proc_alive "$labwc_pid"; then
        rc=$wait_rc; [ "$rc" -ne 0 ] || rc=1
        end_error "labwc exited (status $rc); ending session" "$rc"
    fi
    if ! proc_alive "$sunshine_pid"; then
        rc=$wait_rc; [ "$rc" -ne 0 ] || rc=1
        end_error "sunshine exited (status $rc); ending session" "$rc"
    fi
done
