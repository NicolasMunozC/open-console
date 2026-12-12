#!/usr/bin/env bash
# Spike T3 entrypoint (copy of T2 + audio supervision + input options):
# private PipeWire/WirePlumber + headless labwc + Steam (gamepad UI) +
# Sunshine, all inside one sandbox whose HOME is a per-slot bind mount
# (Steam install, Steam login, Sunshine pairing persist).
set -euo pipefail

SLOT_PORT="${SLOT_PORT:-48989}"
SLOT_NAME="${SLOT_NAME:-open-console-steam}"
SLOT_RES="${SLOT_RES:-1920x1080}"
SLOT_W="${SLOT_RES%x*}" SLOT_H="${SLOT_RES#*x}"
# GAMESCOPE=1 nests Steam in gamescope; default 0 runs Steam directly in labwc
# (gamescope nesting made the Steam UI reload every ~3 s; see docs/spikes/02).
GAMESCOPE="${GAMESCOPE:-0}"
GAMESCOPE_ARGS="${GAMESCOPE_ARGS:--e}"
STEAM_ARGS="${STEAM_ARGS:--gamepadui}"
# STEAM=0: no Steam client (audio/input probes; avoids library copy-up).
STEAM="${STEAM:-1}"
# Sunshine gamepad type (auto|x360|ds4|ds5|switch|...); see docs/spikes/03.
SLOT_GAMEPAD="${SLOT_GAMEPAD:-auto}"

export XDG_RUNTIME_DIR="/tmp/xdg-player"
mkdir -p -m 0700 "$XDG_RUNTIME_DIR"
export LANG=C.UTF-8
LOGDIR="$HOME/.local/state/open-console"
mkdir -p "$LOGDIR"

log() { printf '[slot] %s\n' "$*"; }

# Private session bus and audio: nothing is shared with the host desktop.
# Each daemon is supervised (restarted if it exits) and logs to $LOGDIR, so
# a WirePlumber exit is visible instead of silent (T1/T2 gap).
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
log "pipewire started (private, runtime dir $XDG_RUNTIME_DIR): $(pactl info 2>/dev/null | grep -E '^Server Name' || echo 'pulse not answering')"

# LOGIN_MODE=1: one-time account setup. labwc runs as a window on the host
# desktop (wayland backend, host socket mounted at HOST_WAYLAND) so the user
# can sign in with keyboard/mouse; no Sunshine. Otherwise headless.
LOGIN_MODE="${LOGIN_MODE:-0}"
if [ "$LOGIN_MODE" = 1 ]; then
    [ -S "${HOST_WAYLAND:-}" ] || { log "login mode needs HOST_WAYLAND socket"; exit 1; }
    log "login mode: labwc as a window on the host desktop"
    WLR_BACKENDS=wayland WAYLAND_DISPLAY="$HOST_WAYLAND" labwc &
else
    # Headless wlroots compositor; Steam runs as a client inside it.
    export WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_HEADLESS_OUTPUTS=1
    labwc &
fi
LABWC_PID=$!
for _ in $(seq 50); do
    [ -S "$XDG_RUNTIME_DIR/wayland-0" ] && break
    sleep 0.2
done
[ -S "$XDG_RUNTIME_DIR/wayland-0" ] || { log "labwc did not create wayland-0"; exit 1; }
export WAYLAND_DISPLAY=wayland-0
[ "$LOGIN_MODE" = 1 ] || wlr-randr --output HEADLESS-1 --custom-mode "$SLOT_RES" || log "wlr-randr failed; keeping default mode"
wlr-randr || true

# Point the sandbox Steam at /library (overlay over the real steamapps) as a
# second library folder. Seeded once; Steam owns the file afterwards.
STEAMDIR="$HOME/.local/share/Steam"
if [ ! -f "$STEAMDIR/steamapps/libraryfolders.vdf" ]; then
    mkdir -p "$STEAMDIR/steamapps" "$STEAMDIR/config"
    cat > "$STEAMDIR/steamapps/libraryfolders.vdf" <<'EOF'
"libraryfolders"
{
	"0"
	{
		"path"		"/home/player/.local/share/Steam"
		"label"		""
		"contentid"		"0"
		"totalsize"		"0"
		"apps"
		{
		}
	}
	"1"
	{
		"path"		"/library"
		"label"		"shared-overlay"
		"contentid"		"0"
		"totalsize"		"0"
		"apps"
		{
		}
	}
}
EOF
    cp "$STEAMDIR/steamapps/libraryfolders.vdf" "$STEAMDIR/config/libraryfolders.vdf"
    log "seeded libraryfolders.vdf with /library"
fi

# Game UI: Steam gamepad UI inside nested gamescope; restarted if it exits.
[ "$STEAM" = 1 ] || log "STEAM=0: not starting Steam"
[ "$STEAM" = 1 ] && (
    while true; do
        if [ "$GAMESCOPE" = 1 ]; then
            log "starting gamescope $GAMESCOPE_ARGS -> steam $STEAM_ARGS"
            # shellcheck disable=SC2086
            gamescope --backend wayland -W "$SLOT_W" -H "$SLOT_H" -w "$SLOT_W" -h "$SLOT_H" -f $GAMESCOPE_ARGS \
                -- steam $STEAM_ARGS >>"$LOGDIR/steam.log" 2>&1 || log "gamescope exited ($?)"
        else
            log "starting steam $STEAM_ARGS (no gamescope)"
            # labwc's own Xwayland (abstract socket is private: own netns).
            # shellcheck disable=SC2086
            DISPLAY=:0 steam $STEAM_ARGS >>"$LOGDIR/steam.log" 2>&1 || log "steam exited ($?)"
        fi
        sleep 3
    done
) &

if [ "$LOGIN_MODE" = 1 ]; then
    log "sign in to Steam in the window; close it (or ./run.sh down) when done"
    wait "$LABWC_PID" || true
    exit 0
fi

# Sunshine config and pairing state live in the persistent HOME.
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
    sunshine --creds slot slot >/dev/null 2>&1 || true
fi
# Input: which kernel input paths this slot has (run.sh INPUT=...).
for d in /dev/uinput /dev/uhid; do
    if [ -w "$d" ]; then log "input: $d writable"; else log "input: $d absent or not writable"; fi
done
# Sunshine's libvirtualhid falls back to XTest for keyboard and mouse when
# it cannot use /dev/uinput. XTest into labwc's Xwayland (:0, abstract
# socket in this slot's own netns) reaches only this slot's X11 clients.
export DISPLAY=:0
# Optional preload (SUNSHINE_PRELOAD) e.g. the per-slot device tag shim.
if [ -n "${SUNSHINE_PRELOAD:-}" ]; then
    export LD_PRELOAD="$SUNSHINE_PRELOAD"
    log "sunshine LD_PRELOAD=$LD_PRELOAD OC_SLOT_TAG=${OC_SLOT_TAG:-}"
fi
log "starting sunshine on base port $SLOT_PORT"
exec sunshine "$HOME/.config/sunshine/sunshine.conf"
