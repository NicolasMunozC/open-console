#!/usr/bin/env bash
# Headless Wayland session for the probe Moonlight client; commands are
# started with `podman exec` (see ../run.sh client / client-stream).
set -euo pipefail
export XDG_RUNTIME_DIR=/tmp/xdg-client
mkdir -p -m 0700 "$XDG_RUNTIME_DIR"
export WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_HEADLESS_OUTPUTS=1
export QT_QPA_PLATFORM=wayland
# No Xwayland: nothing in this client needs X11.
labwc --version >/dev/null
exec labwc -s 'sleep infinity' 2>>"$HOME/labwc.log"
