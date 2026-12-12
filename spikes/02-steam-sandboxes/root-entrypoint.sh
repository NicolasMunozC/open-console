#!/bin/sh
# Spike T2: runs as root inside the user namespace only to refresh the loader
# cache (run.sh bind-mounts the host 32-bit NVIDIA libs into /usr/lib32 at
# start), then drops to the player user (uid 1000 = host user via keep-id).
set -eu
ldconfig || echo "[slot] ldconfig failed; 32-bit NVIDIA libs may not resolve" >&2
exec setpriv --reuid=1000 --regid=1000 --init-groups --inh-caps=-all \
    env HOME=/home/player USER=player LOGNAME=player \
    /usr/local/bin/steam-slot-entrypoint "$@"
