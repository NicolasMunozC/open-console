#!/usr/bin/env bash
# Spike T1 entrypoint: private PipeWire + headless labwc + Sunshine for one slot.
set -euo pipefail

SLOT_PORT="${SLOT_PORT:-48989}"
SLOT_NAME="${SLOT_NAME:-open-console-slot}"
SLOT_APP="${SLOT_APP:-vkcube}"
SLOT_RES="${SLOT_RES:-1920x1080}"

export XDG_RUNTIME_DIR="/tmp/xdg-player"
mkdir -p -m 0700 "$XDG_RUNTIME_DIR"

log() { printf '[slot] %s\n' "$*"; }

# Private session bus and audio: nothing is shared with the host desktop.
eval "$(dbus-launch --sh-syntax)"
pipewire & sleep 0.5
wireplumber & pipewire-pulse &
log "pipewire started (private, runtime dir $XDG_RUNTIME_DIR)"

# Headless wlroots compositor; the stand-in game runs inside it.
export WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_HEADLESS_OUTPUTS=1
labwc -s "$SLOT_APP" &
for _ in $(seq 50); do
    [ -S "$XDG_RUNTIME_DIR/wayland-0" ] && break
    sleep 0.2
done
[ -S "$XDG_RUNTIME_DIR/wayland-0" ] || { log "labwc did not create wayland-0"; exit 1; }
export WAYLAND_DISPLAY=wayland-0
wlr-randr --output HEADLESS-1 --custom-mode "$SLOT_RES" || log "wlr-randr failed; keeping default mode"
wlr-randr || true

mkdir -p "$HOME/.config/sunshine"
cat > "$HOME/.config/sunshine/sunshine.conf" <<EOF
sunshine_name = $SLOT_NAME
port = $SLOT_PORT
capture = wlr
encoder = nvenc
origin_web_ui_allowed = lan
min_log_level = info
EOF
cat > "$HOME/.config/sunshine/apps.json" <<'EOF'
{ "env": {}, "apps": [ { "name": "Open Console", "image-path": "" } ] }
EOF

sunshine --creds slot slot >/dev/null 2>&1 || true
log "starting sunshine on base port $SLOT_PORT"
exec sunshine "$HOME/.config/sunshine/sunshine.conf"
